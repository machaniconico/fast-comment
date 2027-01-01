pub(crate) mod commands;
pub(crate) mod frame;
mod reaction;
pub(crate) mod window;

use tauri::ipc::Invoke;

use crate::config::{Live2dConfig, MascotId};
pub use frame::{
    MascotFrame, MascotFrameRouter, MascotLipSync, MascotPlayback, MascotPlaybackStatus,
};
pub use reaction::{classify_reaction, MascotReaction};
pub use window::MascotSnapshot;

pub fn voicevox_profile_speaker_id(id: MascotId) -> Option<u32> {
    match id {
        MascotId::Zundamon => Some(3),
        MascotId::Metan => Some(2),
        MascotId::Tsumugi => Some(8),
        MascotId::Yukari => None,
        MascotId::No7 => Some(29),
        MascotId::Zunko => Some(107),
        MascotId::Mochiko => Some(20),
        MascotId::Hau => Some(10),
    }
}

pub fn window_label(id: MascotId) -> &'static str {
    match id {
        MascotId::Zundamon => "mascot-zundamon",
        MascotId::Metan => "mascot-metan",
        MascotId::Tsumugi => "mascot-tsumugi",
        MascotId::Yukari => "mascot-yukari",
        MascotId::No7 => "mascot-no7",
        MascotId::Zunko => "mascot-zunko",
        MascotId::Mochiko => "mascot-mochiko",
        MascotId::Hau => "mascot-hau",
    }
}

pub fn mascot_id_from_label(label: &str) -> Option<MascotId> {
    MascotId::ALL
        .into_iter()
        .find(|&id| window_label(id) == label)
}

pub fn clear_model_references(models: &mut Live2dConfig, model_id: uuid::Uuid) -> bool {
    let mut changed = false;
    for id in MascotId::ALL {
        let slot = &mut models.model_ids[id];
        if slot
            .as_deref()
            .and_then(|s| uuid::Uuid::parse_str(s.trim()).ok())
            == Some(model_id)
        {
            *slot = None;
            changed = true;
        }
    }
    changed
}

pub fn allowed_from_mascot(label: &str, command: &str) -> bool {
    if mascot_id_from_label(label).is_none() {
        return label != "mascot" && !label.starts_with("mascot-");
    }
    matches!(
        command,
        "mascot_snapshot" | "mascot_window_action" | "live2d_active_model"
    )
}

pub(crate) fn guard(
    handler: impl Fn(Invoke<tauri::Wry>) -> bool + Send + Sync + 'static,
) -> impl Fn(Invoke<tauri::Wry>) -> bool + Send + Sync + 'static {
    move |invoke| {
        if !allowed_from_mascot(invoke.message.webview().label(), invoke.message.command()) {
            invoke
                .resolver
                .reject("このコマンドはマスコットから呼び出せません");
            return true;
        }
        handler(invoke)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mascot_command_allowlist() {
        for command in [
            "mascot_snapshot",
            "mascot_window_action",
            "live2d_active_model",
        ] {
            for id in MascotId::ALL {
                assert!(allowed_from_mascot(window_label(id), command));
            }
            for label in ["mascot", "mascot-other"] {
                assert!(!allowed_from_mascot(label, command));
            }
        }
        for command in [
            "get_config",
            "update_config",
            "open_url",
            "mascot_set_enabled",
            "mascot_set_visible",
            "mascot_tts_playback",
            "live2d_status",
            "live2d_install_sdk",
            "live2d_import_model",
            "live2d_select_model",
            "live2d_delete_model",
            "unknown",
        ] {
            for id in MascotId::ALL {
                assert!(!allowed_from_mascot(window_label(id), command));
            }
            assert!(allowed_from_mascot("main", command));
        }
    }
}
