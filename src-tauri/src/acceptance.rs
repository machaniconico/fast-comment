//! Headless adapter for integration tests. Only window creation, IPC delivery,
//! time and random draws are replaced. The queue and transports run normally.
use crate::{
    backup,
    config::*,
    config_preview::{self, Barrier, PreviewState},
    listeners::ListenerStore,
    mascot::{self, frame::Frames, window::Overview, MascotSnapshot},
    model::MessageKind,
    tts::{self, seika, worker::*, TtsDispatcher, TtsSink},
};
use serde_json::{json, Value};
use std::{
    collections::{HashSet, VecDeque},
    io::Read,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::sync::Notify;
use uuid::Uuid;
#[derive(Debug)]
pub struct Events(Vec<Value>);
impl std::ops::Deref for Events {
    type Target = [Value];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl IntoIterator for Events {
    type Item = Value;
    type IntoIter = std::vec::IntoIter<Value>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}
impl<const N: usize> PartialEq<[Value; N]> for Events {
    fn eq(&self, other: &[Value; N]) -> bool {
        self.0 == other
    }
}
type Reply = Result<Value, Value>;
#[derive(Default)]
pub struct Delivery {
    entered: Notify,
    release: Arc<Notify>,
}
impl Delivery {
    pub async fn wait_until_entered(&self) {
        self.entered.notified().await
    }
    pub fn release(&self) {
        self.release.notify_one()
    }
}
#[derive(Default)]
struct Sink {
    events: Mutex<Vec<Value>>,
    last: Mutex<Option<MascotId>>,
    idle: AtomicBool,
    barrier: Mutex<Option<Arc<Delivery>>>,
    logs: Mutex<Vec<String>>,
}
impl Sink {
    fn emit(&self, target: &str, name: &str, payload: Value) {
        self.events
            .lock()
            .unwrap()
            .push(json!({"target":target,"name":name,"payload":payload}))
    }
}
impl TtsSink for Sink {
    fn waiting(&self, idle: bool) {
        self.idle.store(idle, SeqCst)
    }
    fn assigned(&self, id: Option<MascotId>) {
        if id.is_some() {
            *self.last.lock().unwrap() = id
        }
    }
    fn delivery_barrier(&self) -> Option<Arc<Notify>> {
        self.barrier.lock().unwrap().take().map(|d| {
            d.entered.notify_one();
            d.release.clone()
        })
    }
    fn audio(&self, w: String) {
        self.emit("main", "tts-audio", json!(w))
    }
    fn audio_with_envelope(&self, p: tts::AudioPayload) -> Result<(), String> {
        self.emit("main", "tts-audio", json!(p));
        Ok(())
    }
    fn web_speech(&self, p: tts::WebSpeechPayload) -> Result<(), String> {
        self.emit("main", "tts-speak", json!(p));
        Ok(())
    }
    fn cancel(&self) {
        self.emit("main", "tts-cancel", Value::Null)
    }
    fn notice(&self, level: &'static str, message: String) {
        self.emit(
            "main",
            "tts-notice",
            json!({ "level":level,"message":message }),
        )
    }
    fn backend_notice(&self, backend: TtsBackendKind, code: &str, message: String) {
        self.logs.lock().unwrap().push(message.clone());
        self.emit(
            "main",
            "tts-notice",
            json!({"backend":backend,"code":code,"message":message,"level":"warn"}),
        )
    }
    fn queue_state(&self, p: tts::TtsQueueStatePayload) {
        self.emit("main", "tts-queue-state", json!(p))
    }
}
struct Windows {
    rows: [MascotSnapshot; MascotId::ALL.len()],
    instances: [Option<Uuid>; MascotId::ALL.len()],
}
pub struct AppHarness {
    dir: PathBuf,
    saved: Mutex<AppConfig>,
    live: Arc<Mutex<AppConfig>>,
    preview: Mutex<PreviewState>,
    revision: AtomicU64,
    commits: Mutex<Vec<u64>>,
    tx: tokio::sync::watch::Sender<AppConfig>,
    windows: Mutex<Windows>,
    models: Mutex<HashSet<Uuid>>,
    downloads: Mutex<Option<PathBuf>>,
    listeners: ListenerStore,
    shared: Arc<TtsShared>,
    frames: Arc<Frames>,
    sink: Arc<Sink>,
    draws: Arc<Mutex<VecDeque<usize>>>,
    start: Instant,
    elapsed: Arc<Mutex<Duration>>,
    task: tokio::task::JoinHandle<()>,
    fail: AtomicBool,
    delay: Mutex<Duration>,
}
impl Drop for AppHarness {
    fn drop(&mut self) {
        self.task.abort()
    }
}
impl std::fmt::Debug for AppHarness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AppHarness")
    }
}
fn decode<T: serde::de::DeserializeOwned>(v: &Value) -> Result<T, Value> {
    serde_json::from_value(v.clone()).map_err(|_| json!("invalidInput"))
}
impl AppHarness {
    pub async fn open(dir: &Path) -> anyhow::Result<Self> {
        let cfg = AppConfig::load(dir)?;
        Self::check_launch(&cfg, true).await;
        let live = Arc::new(Mutex::new(cfg.clone()));
        let frames = Arc::new(Frames::default());
        let rows = MascotId::ALL.map(|id| {
            let mut row = MascotSnapshot::from_config(id, &cfg);
            row.visible = row.enabled && cfg.mascot.characters[id].show_on_startup;
            frames.pending.lock().unwrap().update_window(&row);
            row
        });
        let instances = std::array::from_fn(|i| rows[i].visible.then(Uuid::new_v4));
        let sink = Arc::new(Sink::default());
        let mut shared = TtsShared::with_mascot_router(frames.clone());
        let start = Instant::now();
        let elapsed = Arc::new(Mutex::new(Duration::ZERO));
        let clock = elapsed.clone();
        shared.clock = Some(Arc::new(move || start + *clock.lock().unwrap()));
        let shared = Arc::new(shared);
        let draws = Arc::new(Mutex::new(VecDeque::new()));
        let (state, indices) = (live.clone(), draws.clone());
        let mut last_draw = 0;
        let task = tokio::spawn(run_tts_worker(
            shared.clone(),
            sink.clone(),
            TtsDispatcher::new(cfg.tts.clone()),
            move || WorkerSnapshot::from(&*state.lock().unwrap()),
            move |_| {
                last_draw = indices.lock().unwrap().pop_front().unwrap_or(last_draw);
                last_draw
            },
            Default::default(),
        ));
        let (tx, _) = tokio::sync::watch::channel(cfg.clone());
        Ok(Self {
            dir: dir.into(),
            saved: Mutex::new(cfg),
            live,
            preview: Default::default(),
            revision: Default::default(),
            commits: Default::default(),
            tx,
            windows: Mutex::new(Windows { rows, instances }),
            models: Default::default(),
            downloads: Default::default(),
            listeners: ListenerStore::load(dir),
            shared,
            frames,
            sink,
            draws,
            start,
            elapsed,
            task,
            fail: Default::default(),
            delay: Default::default(),
        })
    }
    // Headless runs exercise readiness only, never start a desktop process.
    async fn check_launch(cfg: &AppConfig, startup: bool) {
        let opt = &cfg.tts.options;
        if cfg!(windows) && startup && crate::launches_voicevox(cfg)
            && crate::VoicevoxLauncher::is_loopback_url(&opt.voicevox_url)
        {
            let _ = tts::voicevox::VoicevoxClient::new(&opt.voicevox_url).version().await;
        }
        if crate::launches_bouyomi_after_save(cfg, false) && !opt.bouyomi_path.trim().is_empty() {
            let _ = crate::probe_bouyomi_socket(&opt.bouyomi_host, opt.bouyomi_port).await;
        }
    }
    fn cfg(&self) -> AppConfig {
        self.saved.lock().unwrap().clone()
    }
    fn rev(&self) -> u64 {
        self.revision.load(SeqCst)
    }
    fn snapshot(&self) -> Value {
        let c = self.cfg();
        let p = self.preview.lock().unwrap();
        json!({"config":c.for_ui(),"revision":self.rev(),"previewSync":p.sync(),"epoch":p.epoch,"assistantSeikaPasswordConfigured":!c.credentials.assistant_seika_password.is_empty(),"warnings":[],"protectedOAuth":[]})
    }
    fn publish(&self, row: &MascotSnapshot) {
        self.frames.pending.lock().unwrap().update_window(row);
        for target in ["main", mascot::window_label(row.character)] {
            self.sink.emit(target, "mascot-state", json!(row))
        }
    }
    fn apply(&self, c: AppConfig) {
        let mut windows = self.windows.lock().unwrap();
        for row in &mut windows.rows {
            let id = row.character;
            let slot = &c.mascot.characters[id];
            if row.update_view(
                slot.enabled,
                row.visible && slot.enabled,
                (slot.always_on_top, slot.flip_x),
                Some(slot),
                c.mascot.expressions_enabled,
                c.live2d.model_ids[id].clone(),
                false,
            ) {
                self.publish(row)
            }
        }
        *self.live.lock().unwrap() = c;
    }
    fn commit(&self, next: AppConfig) -> Reply {
        self.commit_with_scope(next, false)
    }
    fn commit_with_scope(&self, next: AppConfig, partial: bool) -> Reply {
        if self.fail.swap(false, SeqCst) {
            return Err(json!("saveFailed"));
        }
        let mut saved = self.saved.lock().unwrap();
        let old = saved.clone();
        let rev = commit_config(&self.dir, &self.revision, &self.tx, &mut saved, next, None)
            .map_err(|_| json!("saveFailed"))?;
        self.commits.lock().unwrap().push(rev);
        self.shared.remove_disabled_channels(&saved);
        let mut p = self.preview.lock().unwrap();
        if partial {
            p.rebase(&old, &saved, rev, "partial");
        } else {
            let epoch = p.epoch + 1;
            *p = Default::default();
            p.epoch = epoch;
        }
        self.apply(p.effective(&saved));
        drop(p);
        drop(saved);
        Ok(self.snapshot())
    }
    pub fn fail_next_config_write(&self) {
        self.fail.store(true, SeqCst)
    }
    pub async fn take_config_commits(&self) -> Vec<u64> {
        std::mem::take(&mut *self.commits.lock().unwrap())
    }
    pub async fn disk_bytes(&self) -> Vec<u8> {
        std::fs::read(AppConfig::path_in(&self.dir)).unwrap()
    }
    pub async fn disk_config(&self) -> Value {
        serde_json::from_slice(&self.disk_bytes().await).unwrap()
    }
    pub async fn effective_config(&self) -> Value {
        json!(self.live.lock().unwrap().for_ui())
    }
    pub async fn export_config(&self) -> Reply {
        backup::export_config(&self.cfg()).map_err(Value::from)
    }
    pub async fn backup_zip(&self) -> anyhow::Result<Vec<u8>> {
        let file = backup::create_backup(&self.dir, 1_800_000_000_000)
            .map_err(|_| anyhow::anyhow!("backup"))?
            .unwrap();
        Ok(std::fs::read(file)?)
    }
    pub async fn import_config(&self, v: Value) -> Reply {
        let c = backup::parse_import(v)?;
        let current = self.cfg();
        let merged = backup::merge_import(&c, &current)?;
        let warnings = backup::import_notices(&c, &current, &merged);
        let mut result = self.commit(merged)?;
        result["warnings"] = json!(warnings);
        Ok(result)
    }
    pub async fn restore_config(&self, v: Value) -> Reply {
        let bytes = serde_json::to_vec(&v).map_err(|_| json!("config"))?;
        let restored = backup::prepare_config(&self.dir, Some(&bytes))
            .map_err(|e| json!(e.to_string()))?
            .ok_or("config")?;
        let result = self.commit(serde_json::from_slice(&restored).map_err(|_| json!("config"))?)?;
        Self::check_launch(&self.cfg(), true).await;
        Ok(result)
    }
    pub async fn restore_zip(&self, b: &[u8]) -> Reply {
        let mut archive =
            zip::ZipArchive::new(std::io::Cursor::new(b)).map_err(|_| json!("zip"))?;
        let mut bytes = vec![];
        archive
            .by_name("config.json")
            .map_err(|_| json!("config"))?
            .take(50 * 1024 * 1024)
            .read_to_end(&mut bytes)
            .map_err(|_| json!("read"))?;
        self.restore_config(serde_json::from_slice(&bytes).map_err(|_| json!("json"))?)
            .await
    }
    pub fn take_events(&self, name: &str) -> Events {
        let mut events = self.sink.events.lock().unwrap();
        let (found, rest) = std::mem::take(&mut *events)
            .into_iter()
            .partition(|v| v["name"] == name);
        *events = rest;
        Events(found)
    }
    pub fn take_all_events(&self) -> Vec<Value> {
        std::mem::take(&mut *self.sink.events.lock().unwrap())
    }
    pub fn take_logs(&self) -> Vec<String> {
        std::mem::take(&mut *self.sink.logs.lock().unwrap())
    }
    pub fn draw_index(&self, i: usize) {
        self.draws.lock().unwrap().push_back(i)
    }
    pub fn draw_indices(&self, indices: impl IntoIterator<Item = usize>) {
        self.draws.lock().unwrap().extend(indices)
    }
    pub async fn draw_mascot(&self, i: usize, previous: Option<&str>) -> Option<String> {
        let id = tts::select_mascot_speaker(
            &self.cfg().mascot,
            previous.and_then(|s| decode(&json!(s)).ok()),
            |_| i,
        );
        json!(id).as_str().map(String::from)
    }
    pub async fn last_assignment(&self) -> Option<String> {
        json!(*self.sink.last.lock().unwrap())
            .as_str()
            .map(String::from)
    }
    pub fn hold_worker(&self) {
        self.shared.held.store(true, SeqCst)
    }
    pub fn release_worker(&self) {
        self.shared.held.store(false, SeqCst);
        self.shared.wake.notify_one()
    }
    pub fn hold_web_speech_delivery(&self) -> Arc<Delivery> {
        let d = Arc::new(Delivery::default());
        *self.sink.barrier.lock().unwrap() = Some(d.clone());
        d
    }
    pub fn time(&self) -> Duration {
        *self.elapsed.lock().unwrap()
    }
    pub async fn advance(&self, d: Duration) {
        self.set_time(self.time() + d).await
    }
    pub async fn set_time(&self, d: Duration) {
        *self.elapsed.lock().unwrap() = d;
        self.shared.wake.notify_one();
        for (id, frame) in self
            .frames
            .pending
            .lock()
            .unwrap()
            .take_frames(self.start + d)
        {
            self.sink
                .emit(mascot::window_label(id), "mascot-frame", json!(frame))
        }
        tokio::task::yield_now().await;
    }
    pub async fn settle_io(&self) {
        tokio::time::sleep(Duration::from_millis(8)).await;
        let until = Instant::now() + Duration::from_secs(20);
        while !self.sink.idle.load(SeqCst)
            && !self.shared.held.load(SeqCst)
            && Instant::now() < until
        {
            tokio::time::sleep(Duration::from_millis(2)).await
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    pub async fn settle(&self) {
        self.settle_io().await
    }
    pub async fn play_until(&self) -> Option<Duration> {
        self.shared
            .core
            .lock()
            .unwrap()
            .play_until()
            .map(|t| t.duration_since(self.start))
    }
    pub async fn playback_registration_count(&self) -> usize {
        self.frames.pending.lock().unwrap().registrations()
    }
    pub async fn playback_registration(&self, id: &str) -> Value {
        let mut v = self.frames.pending.lock().unwrap().registration(id);
        if let Some(until) = self.play_until().await {
            v["durationMs"] = json!(until
                .saturating_sub(self.time() + Duration::from_millis(50))
                .as_millis())
        }
        v
    }
    pub async fn clear_tts(&self) {
        self.shared.clear(self.sink.as_ref())
    }
    pub async fn skip_tts(&self, _id: &Value) {
        self.shared.skip_current(self.sink.as_ref())
    }
    pub async fn queue_snapshot(&self) -> Value {
        json!(self.shared.snapshot())
    }
    pub async fn admit(&self, v: Value) {
        let mut m = crate::system_tts_message(
            Uuid::new_v4().to_string(),
            v["text"].as_str().unwrap().into(),
            0,
        );
        m.kind = MessageKind::Normal;
        m.author.id = v["authorId"].as_str().unwrap().into();
        m.author.name = v["authorName"].as_str().unwrap().into();
        m.route.origin_key = v["channelKey"].as_str().map(String::from);
        m.channel = m.route.origin_key.clone().unwrap_or_default();
        m.skip_tts = v["skip_tts"] == true;
        self.listeners.observe(&mut m);
        let mode = self.live.lock().unwrap().mascot.reaction_mode;
        let reaction =
            self.shared
                .comment_reaction_at_arrival(mode, &m, &crate::moderation::Verdict::Show);
        crate::enqueue_tts_inner(
            self.sink.as_ref(),
            &self.live,
            &self.shared,
            m,
            false,
            reaction,
        );
    }
    pub async fn listener(&self, p: &str, id: &str) -> Value {
        json!(self.listeners.get(p, id))
    }
    pub async fn flush_listeners(&self) -> anyhow::Result<()> {
        self.listeners.flush()
    }
    pub async fn set_listener_muted(&self, p: &str, id: &str, muted: bool) -> Reply {
        Ok(json!(self.listeners.update(p, id, None, None, None, muted)))
    }
    pub async fn seed_listener(&self, p: &str, id: &str, v: Value) {
        self.set_listener_muted(p, id, v["ttsMuted"] == true)
            .await
            .unwrap();
        self.listeners
            .set_voice(p, id, decode(&v["ttsVoice"]).unwrap());
    }
    pub fn seika_limits(&self) -> seika::Limits {
        seika::LIMITS
    }
    pub fn inject_seika_connect_delay(&self, d: Duration) {
        *self.delay.lock().unwrap() = d
    }
    pub fn inject_unvalidated_seika(&self, url: &str, user: &str) {
        let mut c = self.live.lock().unwrap();
        c.tts.options.assistant_seika_url = url.into();
        c.tts.options.assistant_seika_username = user.into()
    }
    pub async fn seika_synthesize_unvalidated(
        &self,
        url: &str,
        user: &str,
        p: &str,
        cid: u32,
        text: &str,
    ) -> Result<tts::SpeechOutput, Value> {
        let mut opt = self.cfg().tts.options;
        opt.assistant_seika_url = url.into();
        opt.assistant_seika_username = user.into();
        seika::synthesize(&opt, p, Some(cid), text)
            .await
            .map_err(seika::error)
    }
    pub fn mascot_window_labels(&self) -> [&'static str; MascotId::ALL.len()] {
        MascotId::ALL.map(mascot::window_label)
    }
    pub fn command_allowed(&self, label: &str, cmd: &str) -> bool {
        mascot::allowed_from_mascot(label, cmd)
    }
    pub fn allowed_commands(&self, label: &str) -> Vec<&'static str> {
        [
            "mascot_snapshot",
            "mascot_window_action",
            "live2d_active_model",
        ]
        .into_iter()
        .filter(|cmd| self.command_allowed(label, cmd))
        .collect()
    }
    pub async fn window_instance(&self, label: &str) -> Option<Uuid> {
        self.windows.lock().unwrap().instances[mascot::mascot_id_from_label(label)? as usize]
    }
    pub async fn close_window(&self, label: &str, instance: &Uuid) -> Value {
        let mut w = self.windows.lock().unwrap();
        let i = mascot::mascot_id_from_label(label).unwrap() as usize;
        if w.instances[i] == Some(*instance) {
            w.instances[i] = None;
            let r = &mut w.rows[i];
            r.update(
                r.enabled,
                false,
                r.always_on_top,
                r.expressions_enabled,
                r.model_id.clone(),
                false,
            );
            self.publish(r)
        }
        json!(w.rows[i])
    }
    pub async fn destroyed_window(&self, label: &str, id: &Uuid) {
        self.close_window(label, id).await;
    }
    pub async fn register_test_model(&self, s: &str) -> anyhow::Result<()> {
        self.models.lock().unwrap().insert(s.parse()?);
        Ok(())
    }
    pub fn set_downloads_for_test(&self, p: &Path) {
        *self.downloads.lock().unwrap() = Some(p.into())
    }
    pub fn create_search_link(&self, target: &Path, link: &Path) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link)
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(target, link).or_else(|_| {
                if [link, target].iter().any(|path| {
                    path.to_string_lossy()
                        .contains(['&', '|', '%', '^', '!', '<', '>', '"', '\r', '\n'])
                }) {
                    return Err(std::io::Error::other("invalid junction path"));
                }
                let status = std::process::Command::new("cmd")
                    .args(["/D", "/C", "mklink", "/J"])
                    .arg(link)
                    .arg(target)
                    .status()?;
                if status.success() {
                    Ok(())
                } else {
                    Err(std::io::Error::other("junction"))
                }
            })
        }
    }

    pub async fn invoke(&self, label: &str, cmd: &str, a: Value) -> Reply {
        if !self.command_allowed(label, cmd) {
            return Err(json!("forbidden"));
        }
        let child = mascot::mascot_id_from_label(label);
        let id = || decode::<MascotId>(&a["character"]);
        let mut cfg = self.cfg();
        let base = a["baseRevision"].as_u64();
        if base.is_some_and(|v| v != self.rev()) {
            return Err(json!({"code":"revisionConflict"}));
        }
        match cmd {
            "get_config" => Ok(self.snapshot()),
            "update_config" => {
                let pass = a.get("assistantSeikaPassword").cloned();
                if pass.is_some() && (base.is_none() || label != "main") {
                    return Err(json!("forbidden"));
                }
                let mut next =
                    crate::parse_config_update(self.rev(), base, a["newConfig"].clone())?;
                seika::set_password(&cfg, &mut next, pass)?;
                config_preview::validate(&cfg, &next)?;
                let result = self.commit(next)?;
                Self::check_launch(&self.cfg(), false).await;
                Ok(result)
            }
            "preview_config" | "clear_config_preview" => {
                let b: Barrier = decode(&json!({"epoch":a["epoch"],"seq":a["seq"]}))?;
                let patch = if cmd == "preview_config" {
                    a["patch"].clone()
                } else {
                    json!({})
                };
                let (next, normalized) = config_preview::prepare(&cfg, patch.clone())?;
                self.preview.lock().unwrap().install(
                    b,
                    patch,
                    normalized.clone(),
                    if cmd == "preview_config" {
                        "preview"
                    } else {
                        "clear"
                    },
                )?;
                self.apply(next);
                Ok(
                    json!({"revision":self.rev(),"epoch":b.epoch,"seq":b.seq,"appliedPatch":normalized,"warnings":[]}),
                )
            }
            "probe_assistant_seika" => {
                if std::mem::take(&mut *self.delay.lock().unwrap()) > seika::LIMITS.connect {
                    return Err(seika::error("timeout"));
                }
                seika::probe(
                    &cfg,
                    a["url"].clone(),
                    a["username"].clone(),
                    a.get("password").cloned(),
                )
                .await
            }
            "set_channel_overrides" => {
                set_channel_overrides_in(
                    &mut cfg,
                    a["key"].as_str().ok_or("key")?,
                    decode(&a["overrides"])?,
                )
                .map_err(|_| json!("channel"))?;
                self.commit_with_scope(cfg, true)?;
                Ok(json!({"revision":self.rev(),"channels":self.cfg().channels}))
            }
            "set_listener_voice" => {
                let record = self.listeners.set_voice_fields(
                    a["platform"].as_str().ok_or("platform")?,
                    a["authorId"].as_str().ok_or("authorId")?,
                    decode(&a["voice"])?,
                );
                self.sink.emit("main", "listener-updated", json!(record));
                Ok(json!(record))
            }
            "set_tts_paused" => {
                let paused = decode(&a["paused"])?;
                self.shared.set_paused(self.sink.as_ref(), paused);
                let targets = self.shared.pause_targets(&self.live.lock().unwrap(), paused);
                for b in targets {
                    let _ = if paused {
                        b.pause_and_clear().await
                    } else {
                        b.resume().await
                    };
                }
                Ok(Value::Null)
            }
            "test_tts" => crate::run_tts_test(self.sink.as_ref(), &self.live, &self.shared, &a)
                .await
                .map(Value::String)
                .map_err(Value::String),
            "tts_speak_text" => {
                crate::enqueue_manual_text(
                    self.sink.as_ref(),
                    &self.live,
                    &self.shared,
                    decode(&a["text"])?,
                )?;
                Ok(Value::Null)
            }
            "mascot_snapshot" => {
                let w = self.windows.lock().unwrap();
                Ok(if let Some(id) = child {
                    json!(w.rows[id as usize])
                } else {
                    json!(Overview::new(w.rows.clone()))
                })
            }
            "mascot_set_enabled" => {
                let id = id()?;
                let enabled = decode(&a["enabled"])?;
                let mut rev = None;
                if cfg.mascot.characters[id].enabled != enabled {
                    cfg.mascot.characters[id].enabled = enabled;
                    self.commit_with_scope(cfg, true)?;
                    if enabled {
                        Self::check_launch(&self.cfg(), false).await;
                    }
                    rev = Some(self.rev())
                }
                Ok(
                    json!({"revision":rev,"snapshot":self.windows.lock().unwrap().rows[id as usize]}),
                )
            }
            "mascot_set_visible" | "mascot_window_action" => {
                let mut w = self.windows.lock().unwrap();
                let i = match child {
                    Some(id) if a["character"].is_null() => id,
                    None if cmd == "mascot_set_visible" => id()?,
                    _ => return Err(json!("forbidden")),
                } as usize;
                let mut r = w.rows[i].clone();
                let (mut visible, mut pin, mut flip) = (r.visible, r.always_on_top, r.flip_x);
                if cmd == "mascot_set_visible" {
                    visible = decode(&a["visible"])?;
                    if visible && !r.enabled {
                        return Err(json!("disabled"));
                    }
                    if visible {
                        w.instances[i].get_or_insert_with(Uuid::new_v4);
                    }
                } else {
                    match a["action"].as_str() {
                        Some("toggle_pin") => pin = !pin,
                        Some("toggle_flip") => flip = !flip,
                        Some("hide") => visible = false,
                        _ => return Err(json!("action")),
                    }
                }
                if r.update_view(
                    r.enabled,
                    visible,
                    (pin, flip),
                    None,
                    r.expressions_enabled,
                    r.model_id.clone(),
                    false,
                ) {
                    self.publish(&r)
                }
                w.rows[i] = r.clone();
                Ok(if child.is_some() {
                    Value::Null
                } else {
                    json!(r)
                })
            }
            "mascot_tts_playback" => {
                self.frames
                    .pending
                    .lock()
                    .unwrap()
                    .report_playback(decode(&a["playback"])?, self.start + self.time())?;
                Ok(Value::Null)
            }
            "live2d_active_model" => {
                let id = match child {
                    Some(id) if a["character"].is_null() => id,
                    None => id()?,
                    _ => return Err(json!("forbidden")),
                };
                Ok(
                    json!({"character":id,"generation":self.windows.lock().unwrap().rows[id as usize].generation}),
                )
            }
            "live2d_status" => Ok(
                json!({"modelIds":cfg.live2d.model_ids,"knownModels":crate::live2d::known_models::discover(self.downloads.lock().unwrap().as_deref())}),
            ),
            "live2d_select_model" | "live2d_delete_model" => {
                let model: Uuid = decode(&a["modelId"])?;
                if !self.models.lock().unwrap().contains(&model) {
                    return Err(json!("model"));
                }
                let changed = if cmd == "live2d_delete_model" {
                    self.models.lock().unwrap().remove(&model);
                    mascot::clear_model_references(&mut cfg.live2d, model)
                } else {
                    cfg.live2d.model_ids[id()?] = Some(model.to_string());
                    true
                };
                if changed {
                    self.commit_with_scope(cfg, true)?;
                }
                Ok(
                    json!({"revision":changed.then(||self.rev()),"modelIds":self.cfg().live2d.model_ids}),
                )
            }
            _ => Err(json!("unknownCommand")),
        }
    }
}
