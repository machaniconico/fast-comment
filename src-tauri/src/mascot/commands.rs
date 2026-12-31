use serde::{Deserialize, Serialize};
use tauri::{AppHandle, WebviewWindow};
use tauri_runtime::ResizeDirection;

use super::{window, MascotSnapshot};
use crate::config::MascotId;
use tauri::Manager;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EnabledCommit {
    revision: Option<u64>,
    snapshot: MascotSnapshot,
}

#[tauri::command]
pub(crate) async fn mascot_set_enabled(
    caller: WebviewWindow,
    app: AppHandle,
    character: MascotId,
    enabled: bool,
) -> Result<EnabledCommit, String> {
    if caller.label() != "main" {
        return Err("マスコットの有効化・無効化はメインウィンドウ専用です".into());
    }
    let state = app.state::<crate::AppState>();
    let write = state.config_write.lock().await;
    let change = {
        let mut current = state.config.lock().unwrap();
        if current.mascot.characters[character].enabled == enabled {
            None
        } else {
            let mut next = current.clone();
            next.mascot.characters[character].enabled = enabled;
            let revision = state
                .commit_config(&mut current, next)
                .map_err(|e| e.to_string())?;
            Some((revision, current.clone()))
        }
    };
    if let Some((_, committed)) = &change {
        if enabled {
            crate::schedule_seika(&app, crate::Intent::saved(committed));
        }
        // 非表示に失敗しても保存済みの revision と実際の表示状態を返す。
        if let Err(error) = window::apply_config(&app, committed).await {
            tracing::warn!("マスコットへの設定反映に失敗しました: {error}");
        }
    }
    drop(write);

    let revision = if let Some((revision, committed)) = change {
        if enabled && crate::launches_bouyomi_after_save(&committed, false) {
            let opt = &committed.tts.options;
            crate::ensure_bouyomi_launched_and_emit_notice(
                app.clone(), opt.bouyomi_path.trim().to_owned(), opt.bouyomi_host.clone(),
                opt.bouyomi_port, opt.bouyomi_launch_elevated,
            ).await;
        }
        Some(revision)
    } else {
        None
    };
    Ok(EnabledCommit {
        revision,
        snapshot: window::snapshot(&app, character).await,
    })
}

#[tauri::command]
pub(crate) async fn mascot_set_visible(
    caller: WebviewWindow,
    app: AppHandle,
    character: MascotId,
    visible: bool,
) -> Result<MascotSnapshot, String> {
    if caller.label() != "main" {
        return Err("マスコットの表示切替はメインウィンドウ専用です".into());
    }
    let state = app.state::<crate::AppState>();
    let _write = state.config_write.lock().await;
    window::set_visible(&app, character, visible).await
}

#[tauri::command]
pub(crate) async fn mascot_snapshot(
    caller: WebviewWindow,
    app: AppHandle,
) -> Result<serde_json::Value, String> {
    if caller.label() == "main" {
        serde_json::to_value(window::overview(&app).await)
    } else {
        let id =
            super::mascot_id_from_label(caller.label()).ok_or("この画面からは利用できません")?;
        serde_json::to_value(window::snapshot(&app, id).await)
    }
    .map_err(|e| e.to_string())
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    Drag,
    Hide,
    TogglePin,
    ToggleFlip,
    Resize,
}

#[tauri::command]
pub(crate) async fn mascot_window_action(
    caller: WebviewWindow,
    app: AppHandle,
    action: Action,
    character: Option<MascotId>,
    edge: Option<ResizeDirection>,
) -> Result<(), String> {
    let id = action_target(caller.label(), character)?;
    match action {
        Action::ToggleFlip => window::toggle_flip(&app, id).await,
        Action::Drag => caller.start_dragging(),
        Action::Hide => return window::set_visible(&app, id, false).await.map(|_| ()),
        Action::TogglePin => window::toggle_pin(&caller, id).await,
        Action::Resize => caller
            .as_ref()
            .window()
            .start_resize_dragging(edge.ok_or("リサイズ方向を指定してください")?),
    }
    .map_err(|error| error.to_string())
}

fn action_target(label: &str, character: Option<MascotId>) -> Result<MascotId, &'static str> {
    let id = super::mascot_id_from_label(label).ok_or("この画面からは利用できません")?;
    if character.is_some() {
        return Err("キャラクターは指定できません");
    }
    Ok(id)
}

#[test]
fn toggle_flip_only_targets_the_calling_mascot() {
    assert!(matches!(
        serde_json::from_str::<Action>(r#""toggle_flip""#),
        Ok(Action::ToggleFlip)
    ));
    for label in ["main", "mascot", "mascot-unknown"] {
        assert!(action_target(label, None).is_err());
    }
    for id in MascotId::ALL {
        let label = super::window_label(id);
        assert_eq!(action_target(label, None), Ok(id));
        for explicit in MascotId::ALL {
            assert!(action_target(label, Some(explicit)).is_err());
        }
    }
}
