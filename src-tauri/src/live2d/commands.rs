use super::{import, known_models, manifest, rig, root, sdk};
use crate::{
    config::{normalize_live2d_model_id, MascotId, MascotModelIds},
    mascot::{self, window},
    AppState,
};
use serde::Serialize;
use std::path::PathBuf;
use tauri::{AppHandle, Manager, WebviewWindow};
use tokio::sync::Mutex;

static MODELS: Mutex<()> = Mutex::const_new(());
static INSTALL: Mutex<()> = Mutex::const_new(());

fn main_root(caller: &WebviewWindow) -> Result<PathBuf, String> {
    if caller.label() != "main" {
        return Err("メインウィンドウ専用です".into());
    }
    root(caller.app_handle()).map_err(|e| e.to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    sdk: sdk::Status,
    models: Vec<manifest::Model>,
    model_ids: MascotModelIds,
    known_models: Vec<known_models::Candidate>,
}

#[tauri::command]
pub(crate) async fn live2d_status(caller: WebviewWindow) -> Result<Status, String> {
    let root = main_root(&caller)?;
    let _lock = MODELS.lock().await;
    let downloads = caller.app_handle().path().download_dir().ok();
    let model_ids = caller
        .state::<AppState>()
        .config
        .lock()
        .unwrap()
        .live2d
        .model_ids
        .clone();
    tokio::task::spawn_blocking(move || {
        Ok(Status {
            sdk: sdk::status(&root),
            models: manifest::list(&root).map_err(|e| e.to_string())?,
            model_ids,
            known_models: known_models::discover(downloads.as_deref()),
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Active {
    character: MascotId,
    generation: u64,
    sdk_installed: bool,
    model: Option<manifest::Model>,
    rig: rig::Rig,
}

#[tauri::command]
pub(crate) async fn live2d_active_model(
    caller: WebviewWindow,
    character: Option<MascotId>,
) -> Result<Active, String> {
    let character = match (caller.label(), character) {
        ("main", Some(id)) => id,
        (label, None) => mascot::mascot_id_from_label(label).ok_or("対象を指定してください")?,
        _ => return Err("この画面からは対象を指定できません".into()),
    };
    let root = root(caller.app_handle()).map_err(|e| e.to_string())?;
    let row = window::snapshot(caller.app_handle(), character).await;
    let id = row.model_id;
    tokio::task::spawn_blocking(move || {
        let model = manifest::list(&root)
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|m| Some(&m.id) == id.as_ref());
        let sdk_installed = sdk::status(&root) == sdk::Status::Installed;
        let rig = model
            .as_ref()
            .filter(|model| sdk_installed && model.kind == manifest::ModelKind::Live2d)
            .map(|model| rig::load(&root, model))
            .unwrap_or_default();
        Ok(Active {
            character,
            generation: row.generation,
            sdk_installed,
            model,
            rig,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn live2d_install_sdk(caller: WebviewWindow, consent: bool) -> Result<(), String> {
    let root = main_root(&caller)?;
    let _lock = INSTALL.lock().await;
    sdk::install(&root, consent)
        .await
        .map_err(|e| e.to_string())?;
    window::refresh_assets(caller.app_handle(), None).await;
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Selection {
    revision: Option<u64>,
    model_ids: MascotModelIds,
    #[serde(skip_serializing_if = "Option::is_none")]
    warning: Option<String>,
}

// 呼び出し側が MODELS と config_write を保持する。
async fn change_models(
    app: &AppHandle,
    edit: impl FnOnce(&mut crate::config::Live2dConfig),
) -> Result<Selection, String> {
    let state = app.state::<AppState>();
    let (revision, model_ids) = {
        let mut current = state.config.lock().unwrap();
        let mut next = current.clone();
        edit(&mut next.live2d);
        let revision = if next.live2d == current.live2d {
            None
        } else {
            Some(
                state
                    .commit_config(&mut current, next)
                    .map_err(|e| e.to_string())?,
            )
        };
        (revision, current.live2d.model_ids.clone())
    };
    if revision.is_some() {
        window::refresh_assets(app, Some(&model_ids)).await;
    }
    Ok(Selection {
        revision,
        model_ids,
        warning: None,
    })
}

async fn select(
    app: &AppHandle,
    character: MascotId,
    model_id: Option<String>,
) -> Result<Selection, String> {
    let state = app.state::<AppState>();
    let _write = state.config_write.lock().await;
    change_models(app, |models| models.model_ids[character] = model_id).await
}

#[tauri::command]
pub(crate) async fn live2d_import_model(
    caller: WebviewWindow,
    character: MascotId,
    path: String,
) -> Result<Selection, String> {
    let root = main_root(&caller)?;
    let _lock = MODELS.lock().await;
    let id = tokio::task::spawn_blocking(move || {
        import::register(&root, path.trim().trim_matches('"').as_ref())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("{e:#}"))?;
    select(caller.app_handle(), character, Some(id)).await
}

#[tauri::command]
pub(crate) async fn live2d_select_model(
    caller: WebviewWindow,
    character: MascotId,
    model_id: Option<String>,
) -> Result<Selection, String> {
    let root = main_root(&caller)?;
    let _lock = MODELS.lock().await;
    let model_id = model_id
        .map(|id| normalize_live2d_model_id(&id).ok_or("モデル ID が不正です"))
        .transpose()?;
    if let Some(id) = &model_id {
        if !manifest::list(&root)
            .map_err(|e| e.to_string())?
            .iter()
            .any(|m| &m.id == id)
        {
            return Err("未登録のモデルです".into());
        }
    }
    select(caller.app_handle(), character, model_id).await
}

#[tauri::command]
pub(crate) async fn live2d_delete_model(
    caller: WebviewWindow,
    model_id: String,
) -> Result<Selection, String> {
    let root = main_root(&caller)?;
    let _lock = MODELS.lock().await;
    let id = uuid::Uuid::parse_str(model_id.trim()).map_err(|_| "モデル ID が不正です")?;
    let model_id = id.to_string();
    let mut models = manifest::list(&root).map_err(|e| e.to_string())?;
    let index = models
        .iter()
        .position(|m| m.id == model_id)
        .ok_or("未登録のモデルです")?;
    models.remove(index);
    let base = root.join("models");
    super::reject_link(&base).map_err(|e| e.to_string())?;
    let app = caller.app_handle();
    let state = app.state::<AppState>();
    let _write = state.config_write.lock().await;
    let mut selection = change_models(app, |models| {
        mascot::clear_model_references(models, id);
    })
    .await?;
    let result = manifest::save(&root, &models).and_then(|_| {
        match std::fs::remove_dir_all(base.join(model_id)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    });
    if let Err(error) = result {
        selection.warning = Some(format!("モデルの削除に失敗しました: {error}"));
    }
    Ok(selection)
}
