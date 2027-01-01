use super::{atomic, read, MIB};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

#[derive(Serialize, Deserialize, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum ModelKind {
    #[default]
    Live2d,
    Psd,
}

#[derive(Serialize, Deserialize, Debug)]
pub(super) struct Model {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: ModelKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub psd: Option<String>,
    pub model3: String,
    pub moc: String,
    pub textures: Vec<String>,
    pub files: BTreeMap<String, String>,
}

pub(super) fn safe_path(path: &str) -> Result<()> {
    ensure!(
        !path.contains("..")
            && !path.contains(['\\', '?', '#', ':', '*', '"', '<', '>', '|'])
            && !path.chars().any(char::is_control)
            && path.split('/').all(|part| !part.is_empty()
                && !part.ends_with(['.', ' '])
                && !crate::templates::is_windows_device_name(part)),
        "不正な相対パスです: {path}"
    );
    Ok(())
}

pub(super) fn asset(path: &str) -> Result<()> {
    safe_path(path)?;
    ensure!(
        [".moc3", ".png", ".json", ".psd"]
            .iter()
            .any(|ext| path.to_ascii_lowercase().ends_with(ext)),
        "未対応の拡張子です: {path}"
    );
    Ok(())
}

pub(super) fn valid_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id)
}

pub(super) fn list(root: &Path) -> Result<Vec<Model>> {
    if !root.join("models.json").try_exists()? {
        return Ok(vec![]);
    }
    let models: Vec<Model> = serde_json::from_slice(&read(root, "models.json", 16 * MIB)?)?;
    for model in &models {
        ensure!(valid_id(&model.id), "モデル ID が不正です");
        for path in model.files.keys() {
            asset(path)?;
        }
    }
    Ok(models)
}

pub(super) fn save(root: &Path, models: &[Model]) -> Result<()> {
    let data = serde_json::to_vec_pretty(models)?;
    ensure!(data.len() <= 16 * MIB as usize, "モデル登録数の上限です");
    atomic(&root.join("models.json"), &data)
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Document {
    version: u32,
    file_references: References,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct References {
    moc: String,
    textures: Vec<String>,
    physics: Option<String>,
    pose: Option<String>,
    display_info: Option<String>,
    user_data: Option<String>,
    #[serde(default)]
    expressions: Vec<Entry>,
    #[serde(default)]
    motions: BTreeMap<String, Vec<Entry>>,
}
#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "File")]
    file: String,
}

pub(super) fn parse(name: &str, data: &[u8]) -> Result<Model> {
    let doc: Document = serde_json::from_slice(data).context("model3.json の形式が不正です")?;
    let r = doc.file_references;
    ensure!(
        doc.version == 3 && !r.textures.is_empty() && r.textures.len() <= 512,
        "Version 3 とテクスチャが必要です"
    );
    let mut files = BTreeMap::new();
    let mut add = |path: &str, suffix: &str| -> Result<()> {
        safe_path(path)?;
        ensure!(
            path.to_ascii_lowercase().ends_with(suffix),
            "参照形式が不正です: {path}"
        );
        files.insert(path.to_owned(), String::new());
        ensure!(files.len() <= 512, "ファイル数の上限を超えています");
        Ok(())
    };
    add(name, ".model3.json")?;
    add(&r.moc, ".moc3")?;
    for file in &r.textures {
        add(file, ".png")?;
    }
    for file in [r.physics, r.pose, r.display_info, r.user_data]
        .into_iter()
        .flatten()
    {
        add(&file, ".json")?;
    }
    for entry in r
        .expressions
        .into_iter()
        .chain(r.motions.into_values().flatten())
    {
        add(&entry.file, ".json")?;
    }
    Ok(Model {
        id: uuid::Uuid::new_v4().to_string(),
        name: name[..name.len() - ".model3.json".len()].into(),
        kind: ModelKind::Live2d,
        psd: None,
        model3: name.into(),
        moc: r.moc,
        textures: r.textures,
        files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_registry_and_japanese_paths() -> Result<()> {
        let temp = tempfile::tempdir()?;
        std::fs::write(
            temp.path().join("models.json"),
            serde_json::json!([{
                "id": uuid::Uuid::new_v4().to_string(), "name":"a", "model3":"a.model3.json",
                "moc":"a.moc3", "textures":["a.png"], "files":{}
            }])
            .to_string(),
        )?;
        let model = &list(temp.path())?[0];
        assert_eq!(model.kind, ModelKind::Live2d);
        assert_eq!(model.psd, None);
        safe_path("春日部つむぎ立ち絵素材.psd")?;
        asset("素材/春日部つむぎ立ち絵素材.PSD")?;
        assert!(safe_path("素材/../春日部つむぎ.psd").is_err());
        Ok(())
    }
}
