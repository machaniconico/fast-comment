//! Main owns one replace-only overlay. The config lock orders commits and publication.
use super::*;
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::LazyLock};

const VOLUME_SCOPE: &str = "masterVolume";
const LIMIT: usize = 2 * 1024 * 1024;
const SAFE: u64 = (1 << 53) - 1;
static FIELDS: LazyLock<BTreeMap<String, String>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../src/lib/previewFields.json")).unwrap()
});

#[derive(Clone, Copy, Deserialize, Serialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Barrier {
    pub epoch: u64,
    pub seq: u64,
}

#[derive(Default)]
pub struct PreviewState {
    pub epoch: u64,
    pub seq: u64,
    patch: Value,
    request: Option<Value>,
    kind: &'static str,
    committed_revision: Option<u64>,
    changed: BTreeMap<String, u64>,
    pub(super) warnings: Vec<String>,
}

fn guard(label: &str, read: bool) -> Result<(), String> {
    if label == "main" || (read && label == "danmaku") {
        Ok(())
    } else {
        Err("forbidden".into())
    }
}

fn check_shape(path: &str, v: &Value) -> Result<(), String> {
    let bad = "invalidPatch";
    for (key, value) in v.as_object().ok_or(bad)? {
        let child = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        if key.contains(['.', '/', '~']) || key.is_empty() {
            return Err(bad.into());
        }
        if FIELDS
            .get(path)
            .is_some_and(|s| s.split_whitespace().any(|k| k == key))
        {
            // The persisted sound and engine decoders deliberately tolerate
            // malformed legacy fields. IPC must reject them before decoding.
            if path == "soundEffects" || path.starts_with("soundEffects.") {
                let valid = match key.as_str() {
                    "enabled" => value.is_boolean(),
                    "volume" => value.as_f64().is_some_and(|n| (0.0..=1.0).contains(&n)),
                    "minIntervalMs" | "minJpy" => value.is_u64(),
                    "sound" => value
                        .as_str()
                        .is_some_and(sound_effects::is_valid_sound_ref),
                    _ => false,
                };
                if !valid {
                    return Err("invalidSound".into());
                }
            }
            if child == "tts.options.masterVolume" && !value.is_number() {
                return Err("invalidTts".into());
            }
            match child.as_str() {
                "tts.options.voicevoxEngine"
                    if !matches!(value.as_str(), Some("voicevox" | "aivisSpeech")) =>
                {
                    return Err("invalidTts".into())
                }
                "obs.position" if !matches!(value.as_str(), Some("top" | "bottom")) => {
                    return Err("invalidObs".into())
                }
                _ => {}
            }
            let row = match child.as_str() {
                "effects.rules" => {
                    Some("enabled keyword emoji count target animation durationMs cooldownMs")
                }
                "tts.options.dictionary" => Some("from to regex"),
                _ => None,
            };
            if let Some(keys) = row {
                for entry in value.as_array().ok_or(bad)? {
                    for (name, field) in entry.as_object().ok_or(bad)? {
                        if !keys.split_whitespace().any(|k| k == name)
                            || field.is_null()
                            || (name == "target"
                                && !matches!(field.as_str(), Some("app" | "obs" | "both")))
                            || (name == "animation"
                                && !field
                                    .as_str()
                                    .is_some_and(|a| config::EFFECT_ANIMATIONS.contains(&a)))
                            || field.is_array()
                            || field.is_object()
                        {
                            return Err(bad.into());
                        }
                    }
                }
            } else if value.is_object()
                || (value.is_array()
                    && !(path == "moderation" || child == "tts.options.excludeUsers"))
            {
                return Err(bad.into());
            }
        } else if FIELDS
            .keys()
            .any(|p| p == &child || p.starts_with(&format!("{child}.")))
        {
            check_shape(&child, value)?;
        } else {
            return Err(bad.into());
        }
    }
    Ok(())
}

fn merge(dst: &mut Value, patch: &Value) {
    if let Some(obj) = patch.as_object() {
        for (key, val) in obj {
            merge(&mut dst[key], val);
        }
    } else {
        *dst = patch.clone()
    }
}
fn project(patch: &mut Value, source: &Value) {
    if let Some(obj) = patch.as_object_mut() {
        for (key, val) in obj {
            project(val, &source[key])
        }
    } else {
        *patch = source.clone()
    }
}
fn overlay(base: &AppConfig, patch: &Value) -> Result<AppConfig, String> {
    if patch
        .as_object()
        .is_none_or(|obj| obj.keys().all(|k| k == "danmaku"))
    {
        return Ok(base.clone());
    }
    let mut data = json!(base);
    if let Some(obj) = patch.as_object() {
        for (k, v) in obj {
            if k != "danmaku" {
                merge(&mut data[k], v)
            }
        }
    }
    AppConfig::validate_seika(&mut data,true)?;
    let mut cfg: AppConfig = serde_json::from_value(data).map_err(|_| "invalidPatch")?;
    if !crate::tts::seika::same_connection(&cfg.tts.options,&base.tts.options) {
        cfg.credentials.assistant_seika_password.clear();
    }
    cfg.normalize_all();
    Ok(cfg)
}
pub(super) fn validate(base: &AppConfig, cfg: &AppConfig) -> Result<(), String> {
    if base.obs.position != cfg.obs.position
        && !matches!(cfg.obs.position.as_str(), "top" | "bottom")
    {
        return Err("invalidObs".into());
    }
    if base.obs.template != cfg.obs.template
        && templates::TemplateRef::parse(&cfg.obs.template).is_err()
    {
        return Err("invalidObs".into());
    }
    if base.goals.template != cfg.goals.template
        && !matches!(
            cfg.goals.template.as_str(),
            "goals" | "goals-neon" | "goals-retro"
        )
        && !matches!(
            templates::TemplateRef::parse(&cfg.goals.template),
            Ok(templates::TemplateRef::Custom(_))
        )
    {
        return Err("invalidGoals".into());
    }
    if base.goals.skin != cfg.goals.skin
        && !matches!(cfg.goals.skin.as_str(), "solid" | "glass" | "minimal")
        && !cfg.goals.skin.strip_prefix("png:").is_some_and(|name| {
            name.len() > 4
                && !name.contains(['/', '\\', '\0'])
                && name.to_ascii_lowercase().ends_with(".png")
        })
    {
        return Err("invalidGoals".into());
    }
    let a = &base.moderation;
    let b = &cfg.moderation;
    for (old, new, error) in [
        (&a.ng_words, &b.ng_words, "invalidNgWords"),
        (&a.ng_users, &b.ng_users, "invalidNgUsers"),
        (&a.highlights, &b.highlights, "invalidHighlights"),
    ] {
        if new != old
            && new
                .iter()
                .any(|s| !old.contains(s) && regex::Regex::new(s).is_err())
        {
            return Err(error.into());
        }
    }
    let old = &base.tts.options;
    let opt = &cfg.tts.options;
    if opt.dictionary != old.dictionary {
        tts_dictionary::validate_edit(&old.dictionary, &opt.dictionary)
            .map_err(|_| "invalidDictionary")?;
    }
    if opt.voicevox_url != old.voicevox_url
        && !reqwest::Url::parse(&opt.voicevox_url)
            .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host().is_some())
    {
        return Err("invalidTts".into());
    }
    if (opt.bouyomi_port != old.bouyomi_port && opt.bouyomi_port == 0)
        || (opt.bouyomi_host != old.bouyomi_host
            && (opt.bouyomi_host.is_empty() || opt.bouyomi_host.contains(['/', ' ', '\n'])))
    {
        return Err("invalidTts".into());
    }
    if !(0.0..=1.0).contains(&cfg.ui.notify_volume) && cfg.ui.notify_volume != base.ui.notify_volume
    {
        return Err("invalidVolume".into());
    }
    if cfg.timer.mode != base.timer.mode
        && !matches!(cfg.timer.mode.as_str(), "elapsed" | "countdown")
    {
        return Err("invalidTimer".into());
    }
    if cfg.goals.layout != base.goals.layout
        && !matches!(
            cfg.goals.layout.as_str(),
            "horizontal" | "vertical" | "grid"
        )
    {
        return Err("invalidGoals".into());
    }
    Ok(())
}
pub fn prepare(base: &AppConfig, mut patch: Value) -> Result<(AppConfig, Value), String> {
    if serde_json::to_vec(&patch)
        .map_err(|_| "invalidPatch")?
        .len()
        > LIMIT
    {
        return Err("previewTooLarge".into());
    }
    // 不適合なキャラ別の声は保存時と同じ固定パスで報告する。
    if let Some(mascot) = patch.get("mascot") {
        AppConfig::validate_seika(&mut json!({"mascot": mascot}), true)?;
    }
    check_shape("", &patch)?;
    if let Some(d) = patch.get_mut("danmaku") {
        for (key, min, max) in [
            ("fontSize", 12., 96.),
            ("durationSec", 2., 30.),
            ("opacity", 0.1, 1.),
            ("maxActive", 20., 1000.),
        ] {
            let mut n = d[key].as_f64().ok_or("invalidDanmaku")?.clamp(min, max);
            if key == "maxActive" {
                n = n.trunc()
            }
            d[key] = json!(n);
        }
        if !matches!(d["area"].as_str(), Some("full" | "top" | "bottom"))
            || ["showName", "outline", "coalesce", "pinGifts"]
                .iter()
                .any(|k| !d[*k].is_boolean())
        {
            return Err("invalidDanmaku".into());
        }
    }
    if patch
        .pointer("/tts/options/dictionary")
        .and_then(Value::as_array)
        .is_some_and(|d| d.len() > config::MAX_TTS_DICTIONARY_ENTRIES)
    {
        return Err("invalidDictionary".into());
    }
    let cfg = overlay(base, &patch)?;
    validate(base, &cfg)?;
    let mut data = json!(cfg);
    data["danmaku"] = patch["danmaku"].clone();
    project(&mut patch, &data);
    Ok((cfg, patch))
}
impl PreviewState {
    pub fn effective(&self, saved: &AppConfig) -> AppConfig {
        if self.patch.is_object() {
            overlay(saved, &self.patch).unwrap_or_else(|_| saved.clone())
        } else {
            saved.clone()
        }
    }
    fn replay(
        &self,
        b: Barrier,
        kind: &str,
        request: &Value,
        revision: u64,
    ) -> Result<Option<Value>, String> {
        if self.epoch == b.epoch
            && self.seq == b.seq
            && self.kind == kind
            && self.request.as_ref() == Some(request)
        {
            return Ok(Some(self.receipt(revision)));
        }
        self.check(b)?;
        Ok(None)
    }
    pub fn install(
        &mut self,
        b: Barrier,
        request: Value,
        normalized: Value,
        kind: &'static str,
    ) -> Result<(), String> {
        self.check(b)?;
        self.seq = b.seq;
        self.kind = kind;
        self.request = Some(request);
        self.patch = normalized;
        self.warnings.clear();
        Ok(())
    }
    pub fn sync(&self) -> Value {
        json!({"epoch":self.epoch,"lastSeq":self.seq,"kind":self.kind,"committedRevision":self.committed_revision,"changed":self.changed,"warnings":self.warnings})
    }
    pub fn danmaku(&self) -> Value {
        json!({"epoch":self.epoch,"seq":self.seq,"settings":self.patch["danmaku"]})
    }
    pub fn check(&self, b: Barrier) -> Result<(), String> {
        if b.epoch != self.epoch || b.seq <= self.seq || b.seq > SAFE {
            Err("stalePreview".into())
        } else {
            Ok(())
        }
    }
    fn receipt(&self, revision: u64) -> Value {
        json!({"epoch":self.epoch,"seq":self.seq,"revision":revision,"appliedPatch":self.patch,"warnings":self.warnings})
    }
    // Revision stamps survive a value changing and later reverting between two reads.
    pub fn rebase(&mut self, old: &AppConfig, new: &AppConfig, rev: u64, scope: &str) {
        let (a, b) = (json!(old), json!(new));
        for (group, fields) in FIELDS.iter() {
            let ptr = format!("/{}", group.replace('.', "/"));
            for field in fields.split_whitespace() {
                let leaf = format!("{ptr}/{field}");
                if a.pointer(&leaf) != b.pointer(&leaf)
                    || (scope == "dictionary" && field == "dictionary")
                    || (scope == VOLUME_SCOPE && field == "masterVolume")
                {
                    self.changed.insert(format!("{group}.{field}"), rev);
                    if let Some(obj) = self.patch.pointer_mut(&ptr).and_then(Value::as_object_mut) {
                        obj.remove(field);
                    }
                }
            }
        }
    }
}

impl AppState {
    fn publish_preview(&self, cfg: AppConfig, prepared: Option<Moderator>) {
        let mut current = self.runtime.lock().unwrap();
        if current.moderation != cfg.moderation {
            let rules = prepared.unwrap_or_else(|| Moderator::new(&cfg.moderation));
            self.moderator.lock().unwrap().replace_rules(rules);
        }
        if current.channels != cfg.channels || current.goals != cfg.goals {
            self.stats_settings_tx
                .send_replace((cfg.channels.clone(), cfg.goals.clone()));
        }
        let open_changed = current.participation.enabled != cfg.participation.enabled;
        *current = cfg;
        if open_changed {
            self.refresh_participation();
        }
    }
    pub(super) fn after_commit(
        &self,
        old: &AppConfig,
        new: &AppConfig,
        revision: u64,
        scope: &'static str,
        barrier: Option<Barrier>,
    ) {
        let mut p = self.preview.lock().unwrap();
        if scope == "import" {
            *p = PreviewState {
                epoch: p.epoch + 1,
                ..Default::default()
            };
        } else if let Some(b) = barrier {
            p.seq = b.seq;
            p.kind = if scope == VOLUME_SCOPE {
                VOLUME_SCOPE
            } else {
                "save"
            };
            p.committed_revision = Some(revision);
            p.request = None;
            p.warnings.clear();
            if scope == VOLUME_SCOPE {
                p.rebase(old, new, revision, scope);
            } else if let Some(m) = p.patch.as_object_mut() {
                m.retain(|k, _| k == "danmaku");
            }
        } else {
            p.rebase(old, new, revision, scope);
        }
        let effective = p.effective(new);
        self.publish_preview(effective, None);
        let epoch = p.epoch;
        let app = self.preview_app.clone();
        tauri::async_runtime::spawn(async move {
            {
                drop(app.state::<AppState>().config.lock().unwrap());
            }
            let _ = app.emit_to(
                "main",
                "config-revision-changed",
                json!({"revision":revision,"epoch":epoch,"scope":scope}),
            );
        });
    }
}

async fn change(
    app: AppHandle,
    state: &AppState,
    b: Barrier,
    base: Option<u64>,
    patch: Value,
    mascot_toggle_versions: BTreeMap<String, u64>,
) -> Result<Value, String> {
    let _write = state.config_write.lock().await;
    let kind = if base.is_some() { "preview" } else { "clear" };
    let mut request = json!({"mascotToggleVersions":mascot_toggle_versions});
    request["patch"] = patch;
    let (saved, revision) = {
        let cfg = state.config.lock().unwrap();
        let revision = state.config_revision.load(Ordering::SeqCst);
        let p = state.preview.lock().unwrap();
        if base.is_some_and(|r| r != revision) {
            return Err("staleConfig".into());
        }
        if let Some(receipt) = p.replay(b, kind, &request, revision)? {
            return Ok(receipt);
        }
        (cfg.clone(), revision)
    };
    let (mut effective, mut normalized) = if base.is_some() {
        prepare(&saved, request["patch"].clone())?
    } else {
        (saved.clone(), json!({}))
    };
    if let Some(sound) = normalized.get_mut("soundEffects") {
        effective
            .sound_effects
            .resolve_missing(|id| state.sounds.contains(id));
        project(sound, &json!(effective.sound_effects));
    }
    let characters = &normalized["mascot"]["characters"];
    let ids = config::MascotId::ALL.map(config::MascotId::key);
    let versions = |field: &str| {
        ids.map(|id| {
            characters[id][field].is_boolean().then(|| {
                mascot_toggle_versions
                    .get(&format!("mascot.characters.{id}.{field}"))
                    .copied()
                    .unwrap_or_default()
            })
        })
    };
    let pin_versions = versions("alwaysOnTop");
    let flip_versions = versions("flipX");
    let changed = state.runtime.lock().unwrap().moderation != effective.moderation;
    let rules = changed.then(|| Moderator::new(&effective.moderation));
    let danmaku = {
        let _cfg = state.config.lock().unwrap();
        if state.config_revision.load(Ordering::SeqCst) != revision {
            return Err("staleConfig".into());
        }
        let mut p = state.preview.lock().unwrap();
        p.install(b, request, normalized, kind)?;
        state.publish_preview(effective.clone(), rules);
        p.danmaku()
    };
    let _ = app.emit_to("danmaku", "danmaku:settings", danmaku);
    let failed = mascot::window::apply_preview(
        &app,
        &effective,
        pin_versions,
        flip_versions,
        base.is_none(),
    )
    .await
    .is_err();
    let mut p = state.preview.lock().unwrap();
    if b.epoch != p.epoch {
        return Err("stalePreview".into());
    }
    if failed {
        p.warnings
            .push("マスコットの最前面設定を反映できませんでした".into())
    }
    Ok(p.receipt(revision))
}

// Only fixed codes and field names cross the window boundary.
#[derive(Serialize)]
pub struct PreviewError {
    code: String,
    paths: Vec<&'static str>,
}

impl From<String> for PreviewError {
    fn from(code: String) -> Self {
        let path = match code.as_str() {
            "invalidNgWords" => "moderation.ngWords",
            "invalidNgUsers" => "moderation.ngUsers",
            "invalidHighlights" => "moderation.highlights",
            "invalidDictionary" => "tts.options.dictionary",
            _ => {
                return Self {
                    code,
                    paths: vec![],
                }
            }
        };
        Self {
            code: if path.starts_with("moderation.") {
                "invalidModeration".into()
            } else {
                code
            },
            paths: vec![path],
        }
    }
}

#[tauri::command]
pub async fn set_tts_master_volume(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    epoch: u64,
    seq: u64,
    volume: f64,
) -> Result<Value, String> {
    guard(window.label(), false)?;
    if !volume.is_finite() {
        return Err("invalidTts".into());
    }
    let _write = state.config_write.lock().await;
    let mut current = state.config.lock().unwrap();
    let token = Barrier { epoch, seq };
    state.preview.lock().unwrap().check(token)?;
    let mut next = current.clone();
    next.tts.options.master_volume = Some(volume.clamp(0.0, 1.0) as f32);
    let revision = state
        .commit_scoped(&mut current, next, VOLUME_SCOPE, None, Some(token))
        .map_err(|_| "saveFailed")?;
    Ok(json!({"revision": revision, "masterVolume": current.tts.options.master_volume}))
}

#[tauri::command]
pub async fn preview_config(
    window: tauri::WebviewWindow,
    app: AppHandle,
    state: State<'_, AppState>,
    epoch: u64,
    seq: u64,
    base_revision: u64,
    patch: Value,
    mascot_toggle_versions: Option<BTreeMap<String, u64>>,
) -> Result<Value, PreviewError> {
    guard(window.label(), false)?;
    change(
        app,
        &state,
        Barrier { epoch, seq },
        Some(base_revision),
        patch,
        mascot_toggle_versions.unwrap_or_default(),
    )
    .await
    .map_err(Into::into)
}
#[tauri::command]
pub async fn clear_config_preview(
    window: tauri::WebviewWindow,
    app: AppHandle,
    state: State<'_, AppState>,
    epoch: u64,
    seq: u64,
) -> Result<Value, PreviewError> {
    guard(window.label(), false)?;
    change(
        app,
        &state,
        Barrier { epoch, seq },
        None,
        json!({}),
        BTreeMap::new(),
    )
    .await
    .map_err(Into::into)
}
#[tauri::command]
pub fn get_danmaku_preview(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Value, PreviewError> {
    guard(window.label(), true)?;
    Ok(state.preview.lock().unwrap().danmaku())
}
// Each page owns its destruction callback. A late callback from a previous
// WebView with the same label must not invalidate a newly loaded page.
pub(super) fn attach_owner(window: tauri::Window) {
    let app = window.app_handle().clone();
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let owner = state.preview_owner.fetch_add(1, Ordering::SeqCst) + 1;
    if owner > 1 {
        reset_owner(&app, owner);
    }
    drop(state);
    window.on_window_event(move |event| {
        if matches!(event, tauri::WindowEvent::Destroyed) {
            reset_owner(&app, owner)
        }
    });
}

fn reset_owner(app: &AppHandle, owner: u64) {
    let state = app.state::<AppState>();
    let epoch = {
        let cfg = state.config.lock().unwrap();
        let mut p = state.preview.lock().unwrap();
        if state.preview_owner.load(Ordering::SeqCst) != owner {
            return;
        }
        *p = PreviewState {
            epoch: p.epoch + 1,
            ..Default::default()
        };
        state.publish_preview(cfg.clone(), None);
        p.epoch
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let _write = state.config_write.lock().await;
        let (live, payload) = {
            let _cfg = state.config.lock().unwrap();
            let p = state.preview.lock().unwrap();
            if p.epoch != epoch {
                return;
            }
            (state.runtime.lock().unwrap().clone(), p.danmaku())
        };
        let _ = app.emit_to("danmaku", "danmaku:settings", payload);
        let cleared = [None; config::MascotId::ALL.len()];
        let _ = mascot::window::apply_preview(&app, &live, cleared, cleared, true).await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mascot_appearance_preview_preserves_explicit_clear() {
        let mut saved = AppConfig::default();
        for id in config::MascotId::ALL {
            saved.mascot.characters[id].psd_outfit = Some("A".into());
            let key = id.key();
            let patch = |row: Value| json!({"mascot":{"characters":{(key):row}}});
            let (cfg, response) =
                prepare(&saved, patch(json!({"defaultExpression":"happy"}))).unwrap();
            assert_eq!(cfg.mascot.characters[id].psd_outfit.as_deref(), Some("A"));
            assert_eq!(response, patch(json!({"defaultExpression":"happy"})));
            for clear in [Value::Null, json!(" "), json!("B\t")] {
                let (cfg, response) = prepare(&saved, patch(json!({"psdOutfit":clear}))).unwrap();
                assert_eq!(response, patch(json!({"psdOutfit":null})));
                assert_eq!(cfg.mascot.characters[id].psd_outfit, None);
                assert_eq!(overlay(&saved, &response).unwrap(), cfg);
            }
            for bad in [json!({"defaultExpression":"nod"}), json!({"psdOutfit":3})] {
                assert!(prepare(&saved, patch(bad)).is_err());
            }
        }
    }

    #[test]
    fn participation_preview_stop_and_rollback_reuse_the_roster() {
        use crate::bus::ParticipationObsSnapshot;
        let mut saved = AppConfig::default();
        saved.participation.enabled = true;
        let roster = [crate::model::Participant {
            platform: "twitch".into(),
            user_id: "id".into(),
            name: "星野".into(),
            shared_anonymous: false,
            picked: true,
        }];
        let (_, patch) = prepare(&saved, json!({"participation":{"enabled":false}})).unwrap();
        let mut preview = PreviewState { patch, ..Default::default() };
        let snapshot = |p: &PreviewState| {
            ParticipationObsSnapshot::project(p.effective(&saved).participation.enabled, &roster)
        };
        assert_eq!(snapshot(&preview), ParticipationObsSnapshot::default());
        preview.patch = json!({});
        assert_eq!(snapshot(&preview), ParticipationObsSnapshot::project(true, &roster));
        assert_ne!(snapshot(&preview), ParticipationObsSnapshot::project(true, &[]));
    }

    #[test]
    fn a02_strict_recursive_allowlist_and_labels() {
        let saved = AppConfig::default();
        for bad in [
            json!({"ui":{"notifySound":true},"obs":{"port":8080}}),
            json!({"tts":{"options":{"bouyomiPath":"bad"}}}),
            json!({"tts":{"options":{"seikaCtlPath":"bad"}}}),
            json!({"tts":{"options":{"dictionary":[["a","b",false]]}}}),
            json!({"effects":{"rules":[{"keyword":"a","other":false}]}}),
            json!({"mascot":{"characters":{"metan":{"enabled":true}}}}),
            json!({"mascot":{"characters":{"unknown":{}}}}),
            json!({"soundEffects":{"bits":{"enabled":null}}}),
            json!({"soundEffects":{"minIntervalMs":-1}}),
            json!({"tts":{"options":{"voicevoxEngine":"other"}}}),
            json!({"effects":{"rules":[{"target":"other"}]}}),
            json!({"credentials":{}}),
            json!({"live2d":{}}),
            json!({"obs":[]}),
            json!({"tts.options":{"readName":true}}),
            json!({"tts":{"options":[]}}),
            json!({"ui":{"notifySound":"true"}}),
            json!({"moderation":{"ngWords":["("]}}),
        ] {
            assert!(prepare(&saved, bad.clone()).is_err(), "{bad}");
        }
        assert_eq!(
            prepare(&saved, json!({"welcome":{"greeting":"x".repeat(LIMIT)}})).unwrap_err(),
            "previewTooLarge"
        );
        for label in [
            "main",
            "danmaku",
            "mascot-zundamon",
            "mascot-metan",
            "mascot-tsumugi",
            "mascot-x",
            "other",
        ] {
            assert_eq!(guard(label, false).is_ok(), label == "main");
            assert_eq!(
                guard(label, true).is_ok(),
                matches!(label, "main" | "danmaku")
            );
        }
        let entry = json!({"from":"あ".repeat(200),"to":"😀".repeat(200),"regex":false});
        assert!(prepare(
            &saved,
            json!({"tts":{"options":{"dictionary":vec![entry.clone();1000]}}})
        )
        .is_ok());
        assert!(prepare(
            &saved,
            json!({"tts":{"options":{"dictionary":vec![entry;1001]}}})
        )
        .is_err());
    }

    #[test]
    fn a02_validation_reports_the_field_without_its_value() {
        let saved = AppConfig::default();
        for field in ["ngWords", "ngUsers", "highlights"] {
            let err = prepare(&saved, json!({"moderation":{(field):["(private"]}})).unwrap_err();
            assert_eq!(
                json!(PreviewError::from(err)),
                json!({
                    "code":"invalidModeration", "paths":[format!("moderation.{field}")]
                })
            );
        }
    }

    #[test]
    fn a03_old_sequence_and_epoch_cannot_overwrite_a_clear() {
        let mut p = PreviewState::default();
        let b = |seq| Barrier { epoch: 0, seq };
        p.install(
            b(2),
            json!({}),
            json!({"timer":{"enabled":true}}),
            "preview",
        )
        .unwrap();
        p.install(b(4), json!({}), json!({}), "clear").unwrap();
        for seq in [0, 1, 2, 3, 4, SAFE + 1] {
            assert!(p.check(b(seq)).is_err())
        }
        assert_eq!(p.sync()["lastSeq"], 4);
        assert_eq!(
            p.replay(b(4), "clear", &json!({}), 2).unwrap().unwrap()["seq"],
            4
        );
        assert!(p.replay(b(4), "preview", &json!({}), 2).is_err());
        assert!(p.replay(b(4), "clear", &json!({"ui":{}}), 2).is_err());
        p.epoch += 1;
        assert!(p.check(b(5)).is_err());
        assert!(p.check(Barrier { epoch: 1, seq: 5 }).is_ok());
    }

    #[test]
    fn volume_commit_even_at_same_value_clears_only_volume() {
        let mut saved = AppConfig::default();
        saved.tts.options.master_volume = Some(1.0);
        for invalid in [json!(null), json!("1"), json!(false)] {
            assert!(prepare(&saved, json!({"tts":{"options":{"masterVolume":invalid}}})).is_err());
        }
        let patch = json!({"tts":{"options":{"masterVolume":-0.2,"readName":false}}});
        let (cfg, patch) = prepare(&saved, patch).unwrap();
        assert_eq!(cfg.tts.options.master_volume, Some(0.0));
        let mut p = PreviewState {
            patch,
            ..Default::default()
        };
        p.rebase(&saved, &saved, 7, VOLUME_SCOPE);
        let opt = p.effective(&saved).tts.options;
        assert_eq!(opt.master_volume, Some(1.0));
        assert!(!opt.read_name);
        assert_eq!(p.sync()["changed"]["tts.options.masterVolume"], 7);
    }

    #[test]
    fn a04_same_dictionary_replacement_and_conflict_history() {
        let mut saved = AppConfig::default();
        let patch = json!({"moderation":{"ngWords":["a"],"highlights":["b"]},"tts":{"options":{"dictionary":[{"from":"x","to":"y"}],"readName":false}}});
        let mut p = PreviewState {
            patch: prepare(&saved, patch).unwrap().1,
            ..Default::default()
        };
        p.rebase(&saved, &saved, 1, "dictionary");
        let old = saved.clone();
        saved.moderation.ng_words.push("c".into());
        saved.goals.show_in_app = true;
        saved.mascot.characters[config::MascotId::Metan].enabled = true;
        p.rebase(&old, &saved, 2, "partial");
        let effective = p.effective(&saved);
        assert!(
            effective.goals.show_in_app
                && effective.mascot.characters[config::MascotId::Metan].enabled
        );
        assert!(effective.tts.options.dictionary.is_empty() && !effective.tts.options.read_name);
        assert_eq!(effective.moderation.ng_words, ["c"]);
        assert_eq!(effective.moderation.highlights, ["b"]);
        p.rebase(&saved, &old, 3, "partial");
        assert_eq!(p.sync()["changed"]["moderation.ngWords"], 3);
        assert!(p.effective(&old).moderation.ng_words.is_empty());
    }
}
