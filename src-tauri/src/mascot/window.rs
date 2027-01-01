use super::{frame::Frames, voicevox_profile_speaker_id, window_label};
use crate::config::{AppConfig, MascotExpression, MascotId, MascotModelIds, MascotSlotConfig};
use serde::Serialize;
use std::sync::Arc;
use tauri::{
    AppHandle, Emitter, EventTarget, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};
use tokio::sync::Mutex;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MascotSnapshot {
    pub character: MascotId,
    pub enabled: bool,
    pub visible: bool,
    pub always_on_top: bool,
    pub flip_x: bool,
    pub default_expression: MascotExpression,
    pub psd_outfit: Option<String>,
    pub expressions_enabled: bool,
    pub expression_epoch: u64,
    pub model_id: Option<String>,
    pub state_revision: u64,
    pub generation: u64,
}

impl MascotSnapshot {
    pub fn from_config(character: MascotId, config: &AppConfig) -> Self {
        let row = &config.mascot.characters[character];
        Self {
            character,
            enabled: row.enabled,
            visible: false,
            always_on_top: row.always_on_top,
            flip_x: row.flip_x,
            default_expression: row.default_expression,
            psd_outfit: row.psd_outfit.clone(),
            expressions_enabled: config.mascot.expressions_enabled,
            expression_epoch: 0,
            model_id: config.live2d.model_ids[character].clone(),
            state_revision: 0,
            generation: 0,
        }
    }
    pub fn update(
        &mut self,
        enabled: bool,
        visible: bool,
        always_on_top: bool,
        expressions_enabled: bool,
        model_id: Option<String>,
        refresh_assets: bool,
    ) -> bool {
        self.update_view(
            enabled,
            visible,
            (always_on_top, self.flip_x),
            None,
            expressions_enabled,
            model_id,
            refresh_assets,
        )
    }

    pub(crate) fn update_view(
        &mut self,
        enabled: bool,
        visible: bool,
        (always_on_top, flip_x): (bool, bool),
        slot: Option<&MascotSlotConfig>,
        expressions_enabled: bool,
        model_id: Option<String>,
        refresh_assets: bool,
    ) -> bool {
        let redraw = refresh_assets
            || self.enabled != enabled
            || self.visible != visible
            || self.model_id != model_id;
        let expressions_changed = self.expressions_enabled != expressions_enabled;
        if !redraw
            && self.always_on_top == always_on_top
            && self.flip_x == flip_x
            && slot.is_none_or(|s| {
                self.default_expression == s.default_expression && self.psd_outfit == s.psd_outfit
            })
            && !expressions_changed
        {
            return false;
        }
        if let Some(slot) = slot {
            self.default_expression = slot.default_expression;
            self.psd_outfit.clone_from(&slot.psd_outfit);
        }
        self.enabled = enabled;
        self.visible = visible;
        self.always_on_top = always_on_top;
        self.flip_x = flip_x;
        self.expressions_enabled = expressions_enabled;
        self.model_id = model_id;
        self.state_revision += 1;
        if expressions_changed {
            self.expression_epoch += 1;
        }
        if redraw {
            self.generation += 1;
        }
        true
    }
    pub fn toggle_flip(&mut self) {
        self.update_view(
            self.enabled,
            self.visible,
            (self.always_on_top, !self.flip_x),
            None,
            self.expressions_enabled,
            self.model_id.clone(),
            false,
        );
    }

    fn publish(&self, app: &AppHandle) {
        app.state::<Arc<Frames>>().update_window(self);
        for label in ["main", window_label(self.character)] {
            if app.get_webview_window(label).is_some() {
                if let Err(error) =
                    app.emit_to(EventTarget::webview_window(label), "mascot-state", self)
                {
                    tracing::warn!(%label,%error,"マスコットの状態通知に失敗");
                }
            }
        }
    }
    fn visibility(&mut self, app: &AppHandle, visible: bool, refresh: bool) {
        if self.update(
            self.enabled,
            visible,
            self.always_on_top,
            self.expressions_enabled,
            self.model_id.clone(),
            refresh,
        ) {
            self.publish(app);
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Overview {
    windows: [MascotSnapshot; MascotId::ALL.len()],
    voicevox_speaker_ids: std::collections::BTreeMap<MascotId, u32>,
}
impl Overview {
    pub(crate) fn new(windows: [MascotSnapshot; MascotId::ALL.len()]) -> Self {
        Self {
            windows,
            voicevox_speaker_ids: MascotId::ALL.into_iter()
                .filter_map(|id| voicevox_profile_speaker_id(id).map(|voice| (id, voice)))
                .collect(),
        }
    }
}

#[derive(Default, Clone, Copy)]
struct TogglePreview {
    restore: Option<bool>,
    preview: Option<(bool, u64)>,
}

impl TogglePreview {
    fn manual(&mut self, value: bool) {
        if self.restore.is_some() {
            self.restore = Some(value);
        }
    }

    // 同じプレビューの再送では、直近の手動操作を上書きしない。
    fn target(
        &mut self,
        current: bool,
        effective: bool,
        version: Option<u64>,
        changed: bool,
        clear: bool,
    ) -> Option<bool> {
        if changed || clear {
            self.preview = None;
            let restore = self.restore.take();
            return if changed { Some(effective) } else { restore };
        }
        let next = Some((effective, version?));
        if self.preview == next {
            return None;
        }
        self.restore.get_or_insert(current);
        self.preview = next;
        Some(effective)
    }
}

#[derive(Default, Clone, Copy)]
struct Pin {
    toggle: TogglePreview,
    retry: Option<bool>,
}

enum ApplyMode {
    Refresh,
    Preview {
        pin_versions: [Option<u64>; MascotId::ALL.len()],
        flip_versions: [Option<u64>; MascotId::ALL.len()],
    },
    Clear,
    Commit {
        pin_changed: [bool; MascotId::ALL.len()],
        flip_changed: [bool; MascotId::ALL.len()],
    },
}

impl ApplyMode {
    fn toggle_targets(
        &self,
        row: &MascotSnapshot,
        slot: &MascotSlotConfig,
        pin: &mut TogglePreview,
        flip: &mut TogglePreview,
    ) -> (Option<bool>, Option<bool>) {
        let i = row.character as usize;
        let (pin_version, flip_version, pin_changed, flip_changed, restore_untouched) = match self {
            Self::Refresh => (None, None, false, false, false),
            Self::Preview {
                pin_versions,
                flip_versions,
            } => (pin_versions[i], flip_versions[i], false, false, true),
            Self::Clear => (None, None, false, false, true),
            // 保存値が変わらなかった項目も手動値に戻し、プレビューを終了する。
            Self::Commit {
                pin_changed,
                flip_changed,
            } => (None, None, pin_changed[i], flip_changed[i], true),
        };
        (
            pin.target(
                row.always_on_top,
                slot.always_on_top,
                pin_version,
                pin_changed,
                restore_untouched && pin_version.is_none(),
            ),
            flip.target(
                row.flip_x,
                slot.flip_x,
                flip_version,
                flip_changed,
                restore_untouched && flip_version.is_none(),
            ),
        )
    }
}

struct Windows {
    pins: [Pin; MascotId::ALL.len()],
    flips: [TogglePreview; MascotId::ALL.len()],
    rows: [MascotSnapshot; MascotId::ALL.len()],
    instances: [Option<uuid::Uuid>; MascotId::ALL.len()],
    exiting: bool,
}
type WindowState = Mutex<Windows>;

pub(crate) fn initialize(app: &AppHandle, config: &AppConfig) {
    app.manage(Arc::new(Frames::default()));
    app.manage(Mutex::new(Windows {
        pins: [Pin::default(); MascotId::ALL.len()],
        flips: [TogglePreview::default(); MascotId::ALL.len()],
        rows: MascotId::ALL.map(|id| MascotSnapshot::from_config(id, config)),
        instances: [None; MascotId::ALL.len()],
        exiting: false,
    }));
    for id in MascotId::ALL {
        let slot = &config.mascot.characters[id];
        if slot.enabled && slot.show_on_startup {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(error) = set_visible(&app, id, true).await {
                    tracing::warn!(?id,%error,"起動時のマスコット表示に失敗");
                }
            });
        }
    }
}

pub(crate) async fn snapshot(app: &AppHandle, id: MascotId) -> MascotSnapshot {
    app.state::<WindowState>().lock().await.rows[id as usize].clone()
}

pub(crate) async fn overview(app: &AppHandle) -> Overview {
    Overview::new(app.state::<WindowState>().lock().await.rows.clone())
}

pub(crate) async fn set_visible(
    app: &AppHandle,
    id: MascotId,
    visible: bool,
) -> Result<MascotSnapshot, String> {
    let state = app.state::<WindowState>();
    let mut windows = state.lock().await;
    let i = id as usize;
    let window = app.get_webview_window(window_label(id));
    if visible {
        if windows.exiting || app.get_webview_window("main").is_none() {
            return Err("終了中です".into());
        }
        if !windows.rows[i].enabled {
            return Err("先にキャラを ON にして保存してください".into());
        }
        let window = match window {
            Some(w) => w,
            None => {
                if windows.instances[i].is_some() {
                    windows.rows[i].visibility(app, false, true);
                }
                let token = uuid::Uuid::new_v4();
                let w = create(app, id, windows.rows[i].always_on_top, token)
                    .map_err(|e| e.to_string())?;
                windows.instances[i] = Some(token);
                w
            }
        };
        window.show().map_err(|e| e.to_string())?;
    } else if let Some(window) = window {
        window.hide().map_err(|e| e.to_string())?;
    }
    windows.rows[i].visibility(app, visible, false);
    Ok(windows.rows[i].clone())
}

pub(crate) async fn toggle_pin(window: &WebviewWindow, id: MascotId) -> tauri::Result<()> {
    let app = window.app_handle();
    let state = app.state::<WindowState>();
    let mut windows = state.lock().await;
    let row = &mut windows.rows[id as usize];
    window.set_always_on_top(!row.always_on_top)?;
    row.update(
        row.enabled,
        row.visible,
        !row.always_on_top,
        row.expressions_enabled,
        row.model_id.clone(),
        false,
    );
    row.publish(app);
    let manual = row.always_on_top;
    let pin = &mut windows.pins[id as usize];
    pin.toggle.manual(manual);
    pin.retry = None;
    Ok(())
}

pub(crate) async fn toggle_flip(app: &AppHandle, id: MascotId) -> tauri::Result<()> {
    let state = app.state::<WindowState>();
    let mut windows = state.lock().await;
    let i = id as usize;
    let row = &mut windows.rows[i];
    row.toggle_flip();
    let manual = row.flip_x;
    row.publish(app);
    windows.flips[i].manual(manual);
    Ok(())
}

pub(crate) async fn apply_config(app: &AppHandle, config: &AppConfig) -> Result<(), String> {
    apply(app, config, ApplyMode::Refresh).await
}

pub(crate) async fn apply_commit(
    app: &AppHandle,
    config: &AppConfig,
    pin_changed: [bool; MascotId::ALL.len()],
    flip_changed: [bool; MascotId::ALL.len()],
) -> Result<(), String> {
    apply(
        app,
        config,
        ApplyMode::Commit {
            pin_changed,
            flip_changed,
        },
    )
    .await
}

pub(crate) async fn apply_preview(
    app: &AppHandle,
    config: &AppConfig,
    pin_versions: [Option<u64>; MascotId::ALL.len()],
    flip_versions: [Option<u64>; MascotId::ALL.len()],
    clear: bool,
) -> Result<(), String> {
    apply(
        app,
        config,
        if clear {
            ApplyMode::Clear
        } else {
            ApplyMode::Preview {
                pin_versions,
                flip_versions,
            }
        },
    )
    .await
}

async fn apply(app: &AppHandle, config: &AppConfig, mode: ApplyMode) -> Result<(), String> {
    let state = app.state::<WindowState>();
    let mut windows = state.lock().await;
    let Windows {
        rows, pins, flips, ..
    } = &mut *windows;
    let mut errors = Vec::new();
    for row in rows {
        let id = row.character;
        let slot = &config.mascot.characters[id];
        let label = window_label(id);
        let window = app.get_webview_window(label);
        let mut visible = row.visible;
        let mut pin = row.always_on_top;
        if !slot.enabled && visible {
            match window.as_ref().map(|w| w.hide()).transpose() {
                Ok(_) => visible = false,
                Err(e) => errors.push(format!("{label} 非表示: {e}")),
            }
        }
        let i = id as usize;
        let memory = &mut pins[i];
        let (pin_target, flip_target) =
            mode.toggle_targets(row, slot, &mut memory.toggle, &mut flips[i]);
        let flip = flip_target.unwrap_or(row.flip_x);
        if let Some(target) = pin_target {
            memory.retry = Some(target);
        }
        if let Some(target) = memory.retry {
            match window
                .as_ref()
                .map(|w| w.set_always_on_top(target))
                .transpose()
            {
                Ok(_) => {
                    pin = target;
                    memory.retry = None;
                }
                Err(e) => errors.push(format!("{label} 最前面: {e}")),
            }
        }
        if row.update_view(
            slot.enabled,
            visible,
            (pin, flip),
            Some(slot),
            config.mascot.expressions_enabled,
            config.live2d.model_ids[id].clone(),
            false,
        ) {
            row.publish(app);
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join(" / "))
    }
}

pub(crate) async fn refresh_assets(app: &AppHandle, models: Option<&MascotModelIds>) {
    let state = app.state::<WindowState>();
    let mut windows = state.lock().await;
    for row in &mut windows.rows {
        let model = models.map_or(&row.model_id, |m| &m[row.character]).clone();
        if row.update(
            row.enabled,
            row.visible,
            row.always_on_top,
            row.expressions_enabled,
            model,
            models.is_none(),
        ) {
            row.publish(app);
        }
    }
}

pub(crate) fn main_destroyed(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<WindowState>();
        let mut windows = state.lock().await;
        windows.exiting = true;
        for row in &mut windows.rows {
            row.visibility(&app, false, true);
            if let Some(w) = app.get_webview_window(window_label(row.character)) {
                if let Err(error) = w.destroy() {
                    tracing::warn!(%error,"マスコット破棄に失敗");
                }
            }
        }
    });
}

fn create(
    app: &AppHandle,
    id: MascotId,
    pin: bool,
    token: uuid::Uuid,
) -> tauri::Result<WebviewWindow> {
    let label = window_label(id);
    let name = match id {
        MascotId::Zundamon => "ずんだもん",
        MascotId::Metan => "四国めたん",
        MascotId::Tsumugi => "春日部つむぎ",
        MascotId::Yukari => "結月ゆかり",
        MascotId::No7 => "No.7",
        MascotId::Zunko => "東北ずん子",
        MascotId::Mochiko => "もち子さん",
        MascotId::Hau => "雨晴はう",
    };
    let window = WebviewWindowBuilder::new(app, label, WebviewUrl::App("mascot.html".into()))
        .title(format!("fast-comment マスコット（{name}）"))
        .inner_size(240.0, 360.0)
        .min_inner_size(176.0, 220.0)
        .transparent(true)
        .decorations(false)
        .resizable(true)
        .maximizable(false)
        .always_on_top(pin)
        .skip_taskbar(true)
        .shadow(false)
        .visible(false)
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
        .build()?;
    let app = app.clone();
    window.on_window_event(move |event| {
        let destroyed = match event {
            tauri::WindowEvent::CloseRequested { api, .. }
                if app.get_webview_window("main").is_some() =>
            {
                api.prevent_close();
                false
            }
            tauri::WindowEvent::Destroyed => true,
            _ => return,
        };
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let state = app.state::<WindowState>();
            let mut windows = state.lock().await;
            let i = id as usize;
            if windows.exiting || windows.instances[i] != Some(token) {
                return;
            }
            if destroyed {
                windows.instances[i] = None;
            } else {
                if let Some(w) = app.get_webview_window(label) {
                    if let Err(error) = w.hide() {
                        tracing::warn!(%label,%error,"非表示に失敗");
                        return;
                    }
                }
            }
            windows.rows[i].visibility(&app, false, destroyed);
        });
    });
    Ok(window)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_saved_off_preview_applies_first_and_restores_manual_on() {
        let saved = AppConfig::default();
        let id = MascotId::Metan;
        let off = &saved.mascot.characters[id];
        let mut row = MascotSnapshot::from_config(id, &saved);
        let mut pin = TogglePreview::default();
        let mut flip = TogglePreview::default();
        row.flip_x = true;
        let preview = ApplyMode::Preview {
            pin_versions: [None; MascotId::ALL.len()],
            flip_versions: MascotId::ALL.map(|id| (id == MascotId::Metan).then_some(0)),
        };
        assert_eq!(
            preview.toggle_targets(&row, off, &mut pin, &mut flip),
            (None, Some(false))
        );
        row.flip_x = false;
        assert_eq!(
            preview.toggle_targets(&row, off, &mut pin, &mut flip),
            (None, None)
        );
        assert_eq!(
            ApplyMode::Clear.toggle_targets(&row, off, &mut pin, &mut flip),
            (None, Some(true))
        );
        assert_eq!(
            ApplyMode::Clear.toggle_targets(&row, off, &mut pin, &mut flip),
            (None, None)
        );
    }

    #[test]
    fn newer_off_preview_applies_and_same_generation_preserves_manual_on() {
        let mut flip = TogglePreview::default();
        assert_eq!(
            flip.target(false, false, Some(2), false, false),
            Some(false)
        );
        flip.manual(true);
        assert_eq!(flip.target(true, false, Some(2), false, false), None);
        assert_eq!(flip.target(true, false, Some(4), false, false), Some(false));
        flip.manual(true);
        assert_eq!(flip.target(true, false, Some(4), false, false), None);
        assert_eq!(flip.target(true, false, None, false, true), Some(true));
    }

    #[test]
    fn flip_preview_back_to_saved_off_restores_manual_on_only_on_clear() {
        let mut flip = TogglePreview::default();
        flip.manual(true);
        assert_eq!(flip.target(true, true, Some(0), false, false), Some(true));
        assert_eq!(flip.target(true, false, Some(0), false, false), Some(false));
        assert_eq!(flip.target(false, false, None, false, true), Some(true));
    }

    #[test]
    fn unrelated_commit_keeps_manual_flip() {
        let mut flip = TogglePreview::default();
        flip.manual(true);
        assert_eq!(flip.target(true, false, None, false, false), None);
        assert_eq!(flip.target(true, false, None, false, true), None);
    }

    #[test]
    fn unrelated_commit_ends_pin_and_flip_previews_after_return_to_saved() {
        let id = MascotId::Metan;
        let mut saved = AppConfig::default();
        saved.mascot.characters.metan.always_on_top = false;
        let off = &saved.mascot.characters[id];
        let mut on = off.clone();
        on.always_on_top = true;
        on.flip_x = true;
        let mut row = MascotSnapshot::from_config(id, &saved);
        let mut pin = Pin::default();
        let mut flip = TogglePreview::default();
        row.always_on_top = true;
        row.flip_x = true;
        let preview = ApplyMode::Preview {
            pin_versions: MascotId::ALL.map(|id| (id == MascotId::Metan).then_some(0)),
            flip_versions: MascotId::ALL.map(|id| (id == MascotId::Metan).then_some(0)),
        };
        assert_eq!(
            preview.toggle_targets(&row, &on, &mut pin.toggle, &mut flip),
            (Some(true), Some(true))
        );
        assert_eq!(
            preview.toggle_targets(&row, off, &mut pin.toggle, &mut flip),
            (Some(false), Some(false))
        );
        row.always_on_top = false;
        row.flip_x = false;

        let commit = ApplyMode::Commit {
            pin_changed: [false; MascotId::ALL.len()],
            flip_changed: [false; MascotId::ALL.len()],
        };
        assert_eq!(
            commit.toggle_targets(&row, off, &mut pin.toggle, &mut flip),
            (Some(true), Some(true))
        );
        for toggle in [pin.toggle, flip] {
            assert_eq!(toggle.restore, None);
            assert_eq!(toggle.preview, None);
        }
        row.always_on_top = true;
        row.flip_x = true;
        assert_eq!(
            ApplyMode::Clear.toggle_targets(&row, off, &mut pin.toggle, &mut flip),
            (None, None)
        );
    }

    #[test]
    fn pin_clear_restores_latest_manual_value_after_return_to_saved() {
        let mut pin = Pin::default();
        let toggle = &mut pin.toggle;
        assert_eq!(
            toggle.target(true, false, Some(0), false, false),
            Some(false)
        );
        assert_eq!(
            toggle.target(false, true, Some(0), false, false),
            Some(true)
        );
        toggle.manual(false);
        assert_eq!(toggle.target(false, true, Some(0), false, false), None);
        assert_eq!(toggle.target(false, true, None, false, true), Some(false));
        assert_eq!(toggle.target(false, true, None, false, true), None);
    }

    #[test]
    fn flip_preview_respects_manual_changes_and_commit_boundaries() {
        let mut flip = TogglePreview::default();
        assert_eq!(flip.target(false, true, Some(0), false, false), Some(true));
        assert_eq!(flip.target(true, false, Some(0), false, false), Some(false));
        // 手動で反転済みの状態から開始し、プレビュー中に再度操作する。
        assert_eq!(flip.target(true, true, Some(0), false, false), Some(true));
        flip.manual(false);
        assert_eq!(flip.target(false, true, Some(0), false, false), None);
        assert_eq!(flip.target(false, false, None, false, false), None);
        assert_eq!(
            flip.target(false, false, Some(0), false, false),
            Some(false)
        );
        assert_eq!(flip.target(false, true, Some(0), false, false), Some(true));
        flip.manual(false);
        assert_eq!(flip.target(false, true, None, true, true), Some(true));
        assert_eq!(flip.target(false, true, None, false, true), None);
    }

    #[test]
    fn appearance_survives_window_actions_and_asset_refresh() {
        let mut cfg = AppConfig::default();
        let mut row = MascotSnapshot::from_config(MascotId::Metan, &cfg);
        let slot = &mut cfg.mascot.characters.metan;
        slot.default_expression = MascotExpression::Shy;
        slot.psd_outfit = Some("A".into());
        let enabled = row.expressions_enabled;
        assert!(row.update_view(
            false,
            false,
            (true, false),
            Some(slot),
            enabled,
            None,
            false
        ));
        assert_eq!(
            (row.state_revision, row.generation, row.expression_epoch),
            (1, 0, 0)
        );
        row.toggle_flip();
        assert!(row.update(true, true, false, enabled, Some("model".into()), true));
        assert_eq!(row.default_expression, MascotExpression::Shy);
        assert_eq!(row.psd_outfit.as_deref(), Some("A"));
        assert_eq!(
            (row.state_revision, row.generation, row.expression_epoch),
            (3, 1, 0)
        );
    }

    #[test]
    fn flip_only_advances_the_target_revision() {
        let mut cfg = AppConfig::default();
        cfg.mascot.expressions_enabled = true;
        cfg.mascot.characters.metan.flip_x = true;
        let mut rows = MascotId::ALL.map(|id| MascotSnapshot::from_config(id, &cfg));
        let row = &mut rows[1];
        assert!(row.flip_x);
        assert!(row.update_view(false, false, (true, false), None, true, None, false));
        assert!(!row.update_view(false, false, (true, false), None, true, None, false));
        assert_eq!(
            (row.state_revision, row.generation, row.expression_epoch),
            (1, 0, 0)
        );
        assert!(row.update_view(true, true, (false, true), None, true, Some("a".into()), false));
        assert_eq!((row.state_revision, row.generation), (2, 1));
        for visible in [false, true] {
            assert!(row.update(true, visible, false, true, Some("b".into()), false));
            assert!(row.flip_x);
        }
        assert_eq!(rows.map(|r| r.state_revision), MascotId::ALL.map(|id| if id == MascotId::Metan { 4 } else { 0 }));
    }

    #[test]
    fn expression_epoch_changes_only_when_expressions_toggle() {
        let mut config = AppConfig::default();
        config.mascot.expressions_enabled = false;
        let mut row = MascotSnapshot::from_config(MascotId::Metan, &config);
        assert!(!row.expressions_enabled);
        assert_eq!(row.expression_epoch, 0);
        for (enabled, epoch) in [(true, 1), (false, 2)] {
            assert!(row.update(false, false, true, enabled, None, false));
            assert_eq!(row.expressions_enabled, enabled);
            assert!(!row.update(false, false, true, enabled, None, false));
            assert_eq!(
                (row.state_revision, row.expression_epoch, row.generation),
                (epoch, epoch, 0)
            );
        }
        assert!(row.update(false, false, false, false, None, false));
        assert_eq!(
            (row.state_revision, row.expression_epoch, row.generation),
            (3, 2, 0)
        );
    }

    #[test]
    fn snapshot_generation_changes_only_when_published_values_change() {
        let mut cfg = AppConfig::default();
        cfg.mascot.expressions_enabled = true;
        let mut rows = MascotId::ALL.map(|id| MascotSnapshot::from_config(id, &cfg));
        let row = &mut rows[0];
        assert!(!row.update(false, false, true, true, None, false));
        assert!(row.update(true, true, true, true, Some("model".into()), false));
        assert!(row.update(true, true, false, true, Some("model".into()), false));
        let single = serde_json::to_value(row).unwrap();
        assert_eq!(
            single,
            serde_json::json!({"character":"zundamon","enabled":true,"visible":true,"alwaysOnTop":false,"flipX":false,"defaultExpression":"neutral","psdOutfit":null,"expressionsEnabled":true,"expressionEpoch":0,"modelId":"model","stateRevision":2,"generation":1})
        );
        let main = serde_json::to_value(Overview::new(rows)).unwrap();
        assert_eq!(main["windows"][0], single);
        assert_eq!(main["windows"].as_array().unwrap().len(), MascotId::ALL.len());
        for (index, id) in MascotId::ALL.into_iter().enumerate() {
            assert_eq!(main["windows"][index]["character"], id.key());
        }
        assert_eq!(
            main["voicevoxSpeakerIds"],
            serde_json::json!({
                "zundamon":3, "metan":2, "tsumugi":8, "no7":29,
                "zunko":107, "mochiko":20, "hau":10
            })
        );
    }
}
