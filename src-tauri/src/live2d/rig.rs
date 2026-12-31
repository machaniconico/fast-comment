use std::{collections::BTreeMap, path::Path};

use serde::{Deserialize, Serialize};

use super::{manifest::Model, protocol::read_asset, MIB};

const EXPRESSIONS: [&str; 6] = [
    "exp_smile",
    "exp_laugh",
    "exp_surprise",
    "exp_sad3",
    "exp_angry",
    "exp_shy",
];

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Rig {
    eye_blink: Vec<String>,
    lip_sync: Vec<String>,
    expressions: BTreeMap<&'static str, Vec<Parameter>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ModelDocument {
    #[serde(default)]
    groups: Vec<Group>,
    file_references: References,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Group {
    target: String,
    name: String,
    #[serde(rename = "Ids")]
    ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct References {
    #[serde(default)]
    expressions: Vec<Expression>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Expression {
    #[serde(default)]
    name: String,
    file: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ExpressionDocument {
    parameters: Vec<Parameter>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase", deserialize = "PascalCase"))]
struct Parameter {
    id: String,
    value: f32,
    #[serde(default)]
    blend: Blend,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase", deserialize = "PascalCase"))]
enum Blend {
    #[default]
    Add,
    Multiply,
    Overwrite,
}

pub(super) fn load(root: &Path, model: &Model) -> Rig {
    let read = |path| read_asset(root, model, path, MIB).ok();
    let Some(doc) =
        read(&model.model3).and_then(|data| serde_json::from_slice::<ModelDocument>(&data).ok())
    else {
        return Rig::default();
    };

    let mut rig = Rig::default();
    for group in doc.groups {
        let target = match (group.target.as_str(), group.name.as_str()) {
            ("Parameter", "EyeBlink") => &mut rig.eye_blink,
            ("Parameter", "LipSync") => &mut rig.lip_sync,
            _ => continue,
        };
        target.extend(
            group
                .ids
                .into_iter()
                .take(64_usize.saturating_sub(target.len())),
        );
    }
    for name in EXPRESSIONS {
        let expressions = &doc.file_references.expressions;
        let entry = expressions
            .iter()
            .find(|entry| entry.name == name)
            .or_else(|| {
                expressions.iter().find(|entry| {
                    entry
                        .file
                        .rsplit('/')
                        .next()
                        .and_then(|file| file.strip_suffix(".exp3.json"))
                        == Some(name)
                })
            });
        let params = entry
            .and_then(|entry| read(&entry.file))
            .and_then(|data| serde_json::from_slice::<ExpressionDocument>(&data).ok())
            .map(|doc| doc.parameters)
            .filter(|params| !params.is_empty() && params.len() <= 512);
        if let Some(params) = params {
            rig.expressions.insert(name, params);
        }
    }
    rig
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live2d::{import, manifest};
    use serde_json::json;

    #[test]
    fn reads_registered_groups_and_expressions_from_an_existing_model() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let path = root.join("rig.zip");
        let files: &[(&str, &[u8])] = &[
            (
                "a.model3.json",
                br#"{
                "Version":3,
                "FileReferences":{
                    "Moc":"a.moc3","Textures":["a.png"],
                    "Expressions":[{"Name":"smile","File":"faces/exp_smile.exp3.json"}]
                },
                "Groups":[
                    {"Name":"EyeBlink","Target":"Parameter","Ids":["CustomEye"]},
                    {"Name":"LipSync","Target":"Parameter","Ids":["CustomMouth"]}
                ]
            }"#,
            ),
            ("a.moc3", b"moc"),
            ("a.png", b"png"),
            (
                "faces/exp_smile.exp3.json",
                br#"{
                "Parameters":[{"Id":"Smile","Value":1,"Blend":"Overwrite"}]
            }"#,
            ),
        ];
        std::fs::write(&path, import::tests::archive(files))?;
        let id = import::register(root, &path)?;
        let model = manifest::list(root)?.remove(0);
        assert_eq!(
            serde_json::to_value(load(root, &model))?,
            json!({
                "eyeBlink": ["CustomEye"],
                "lipSync": ["CustomMouth"],
                "expressions": {
                    "exp_smile": [{"id":"Smile","value":1.0,"blend":"overwrite"}]
                }
            })
        );

        std::fs::write(
            root.join("models")
                .join(id)
                .join("faces/exp_smile.exp3.json"),
            b"{}",
        )?;
        assert!(load(root, &model).expressions.is_empty());
        Ok(())
    }
}
