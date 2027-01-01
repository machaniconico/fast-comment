//! 読み上げワーカー。単一キュー、epoch ゲートと WAV 長による一件先読み。

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::queue::{PushResult, TtsJob, TtsQueueCore};
use super::seika_launcher::{Recovery, Request};
use super::{
    channel_allows_tts, SpeakContext, SpeechOutput, TtsDispatcher, TtsQueueItem,
    TtsQueueStatePayload, TtsSink,
};
use crate::{
    config::{AppConfig, MascotConfig, MascotId, MascotReactionMode, TtsConfig},
    mascot::{classify_reaction, MascotReaction},
    model::{ChatMessage, ModerationEvent},
    moderation::Verdict,
};

/// 直近の配信側モデレーションを覚えておく件数上限。
const RECENT_MODERATION_MAX: usize = 512;
/// 覚えたイベントが後着コメントに効く時間(単調時計)。
const RECENT_MODERATION_TTL: Duration = Duration::from_secs(10);

/// 処理済みの配信側モデレーション(有界・短命)。イベントより後に TTS へ投入された
/// 対象コメント(`before_ms` 以前の ChatCleared / UserCleared、ID 指定の MessageDeleted)を弾く。
#[derive(Default)]
struct RecentModeration {
    entries: VecDeque<(Instant, ModerationEvent)>,
}

impl RecentModeration {
    fn record(&mut self, events: &[ModerationEvent], now: Instant) {
        for event in events {
            self.entries.push_back((now, event.clone()));
        }
        while self.entries.len() > RECENT_MODERATION_MAX {
            self.entries.pop_front();
        }
    }

    /// 失効判定はエントリごと。生きているイベントのどれかが `msg` を対象にすれば true。
    fn blocks(&mut self, msg: &ChatMessage, now: Instant) -> bool {
        self.entries
            .retain(|(at, _)| now.saturating_duration_since(*at) <= RECENT_MODERATION_TTL);
        self.entries.iter().any(|(_, e)| e.matches(msg))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TtsWorkerConfig {
    pub tts: TtsConfig,
    pub mascot: MascotConfig,
}

pub trait TtsMascotRouter: Send + Sync {
    fn react_to_visible_comment(&self, msg: &ChatMessage, verdict: &Verdict);
    fn push_speaker_reaction(&self, speaker: MascotId, reaction: MascotReaction);
    fn register_audio(
        &self,
        utterance_id: uuid::Uuid,
        speaker: MascotId,
        amplitudes: Vec<u8>,
        reaction: Option<MascotReaction>,
    ) -> bool;
    fn discard_audio(&self, utterance_id: uuid::Uuid);
    fn cancel(&self);
}

#[derive(Default)]
pub struct TtsShared {
    router: Option<Arc<dyn TtsMascotRouter>>,
    pub(crate) clock: Option<Arc<dyn Fn() -> Instant + Send + Sync>>,
    pub(crate) held: std::sync::atomic::AtomicBool,
    paused_endpoints: Mutex<Vec<(String, u16)>>,
    recovery: Mutex<Option<CancellationToken>>,
    pub core: Mutex<TtsQueueCore>,
    pub wake: Notify,
    last_drop_notice: Mutex<Option<Instant>>,
    recent_moderation: Mutex<RecentModeration>,
}

struct Registration<'a>(&'a TtsShared);
impl Drop for Registration<'_> {
    fn drop(&mut self) {
        self.0.recovery.lock().unwrap().take();
    }
}

impl TtsShared {
    // Always called with core locked, just like the registration at pop.
    fn cancel_recovery(&self) {
        if let Some(token) = self.recovery.lock().unwrap().as_ref() {
            token.cancel();
        }
    }

    fn now(&self) -> Instant {
        self.clock.as_ref().map_or_else(Instant::now, |f| f())
    }
    pub fn with_mascot_router(router: Arc<dyn TtsMascotRouter>) -> Self {
        Self {
            router: Some(router),
            ..Default::default()
        }
    }

    pub fn comment_reaction_at_arrival(
        &self,
        mode: MascotReactionMode,
        msg: &ChatMessage,
        verdict: &Verdict,
    ) -> Option<MascotReaction> {
        match mode {
            MascotReactionMode::AllVisible => {
                if let Some(router) = &self.router {
                    router.react_to_visible_comment(msg, verdict);
                }
                None
            }
            MascotReactionMode::SpeakerOnly => classify_reaction(msg, verdict),
        }
    }

    fn dropped(&self, sink: &dyn TtsSink, count: usize) {
        if count == 0 {
            return;
        }
        let now = Instant::now();
        let mut last = self.last_drop_notice.lock().unwrap();
        if last.is_some_and(|t| now.duration_since(t) < Duration::from_secs(30)) {
            return;
        }
        *last = Some(now);
        sink.notice(
            "info",
            format!("読み上げの待機上限を超えたコメントを {count} 件スキップしました"),
        );
    }

    pub fn enqueue(&self, sink: &dyn TtsSink, msg: ChatMessage, max_pending: usize) -> PushResult {
        let result = self.enqueue_silent(msg, max_pending);
        self.after_enqueue(sink, &result);
        result
    }

    /// 通知を出さずに投入する。呼び出し側が他のロックを放してから `after_enqueue` を呼ぶ。
    pub fn enqueue_silent(&self, msg: ChatMessage, max_pending: usize) -> PushResult {
        self.enqueue_silent_with_reaction(msg, max_pending, None)
    }

    pub fn enqueue_silent_with_reaction(
        &self,
        msg: ChatMessage,
        max_pending: usize,
        speaker_reaction: Option<MascotReaction>,
    ) -> PushResult {
        if self
            .recent_moderation
            .lock()
            .unwrap()
            .blocks(&msg, Instant::now())
        {
            return PushResult::RejectedModerated;
        }
        self.push_job(msg, max_pending, speaker_reaction, None)
    }

    pub(crate) fn push_job(
        &self,
        msg: ChatMessage,
        max_pending: usize,
        speaker_reaction: Option<MascotReaction>,
        target: Option<super::queue::TestTarget>,
    ) -> PushResult {
        let job = TtsJob {
            target,
            speaker_reaction,
            item: TtsQueueItem::from_message(&msg),
            msg,
            enqueued_at: self.now(),
        };
        let result = self.core.lock().unwrap().push(job, max_pending);
        if let PushResult::Queued { .. } = result {
            self.wake.notify_one();
        }
        result
    }

    pub fn after_enqueue(&self, sink: &dyn TtsSink, result: &PushResult) {
        if matches!(result, PushResult::RejectedModerated) {
            return;
        }
        self.emit_queue_state(sink);
        if let PushResult::Queued { dropped_oldest } = *result {
            self.dropped(sink, dropped_oldest);
        }
    }

    /// 現在のキューを通知する。キューのロック内で取るので通知の順序は変更順と揃う。
    pub fn emit_queue_state(&self, sink: &dyn TtsSink) {
        let core = self.core.lock().unwrap();
        sink.queue_state(core.snapshot());
    }

    pub fn clear(&self, sink: &dyn TtsSink) {
        {
            let mut core = self.core.lock().unwrap();
            self.cancel_recovery();
            core.clear();
            if let Some(router) = &self.router {
                router.cancel();
            }
            sink.cancel();
            sink.queue_state(core.snapshot());
        }
        self.wake.notify_one();
    }

    fn pause_target_endpoints(&self, cfg: &AppConfig, paused: bool) -> Vec<(String, u16)> {
        let opt = &cfg.tts.options;
        let endpoint = cfg
            .active_engine(crate::config::TtsBackendKind::Bouyomi)
            .then(|| (opt.bouyomi_host.trim().to_owned(), opt.bouyomi_port));

        // 一時停止中に設定が変わっても、再開時は停止した全接続先に送る。
        let mut endpoints = self.paused_endpoints.lock().unwrap();
        if let Some(current) = &endpoint {
            if !endpoints.contains(current) {
                endpoints.push(current.clone());
            }
        }
        if paused {
            endpoint.into_iter().collect()
        } else {
            std::mem::take(&mut *endpoints)
        }
    }

    pub(crate) fn pause_targets(
        &self,
        cfg: &AppConfig,
        paused: bool,
    ) -> Vec<super::bouyomi::BouyomiBackend> {
        let mut current = cfg.tts.clone();
        self.pause_target_endpoints(cfg, paused)
            .into_iter()
            .map(|(host, port)| {
                current.options.bouyomi_host = host;
                current.options.bouyomi_port = port;
                TtsDispatcher::build_bouyomi(&current)
            })
            .collect()
    }

    pub fn set_paused(&self, sink: &dyn TtsSink, paused: bool) {
        {
            let mut core = self.core.lock().unwrap();
            core.set_paused(paused);
            if paused {
                self.cancel_recovery();
                if let Some(router) = &self.router {
                    router.cancel();
                }
                sink.cancel();
            }
            sink.queue_state(core.snapshot());
        }
        self.wake.notify_one();
    }

    pub fn skip_current(&self, sink: &dyn TtsSink) {
        {
            let mut core = self.core.lock().unwrap();
            self.cancel_recovery();
            core.skip_current(self.now());
            if let Some(router) = &self.router {
                router.cancel();
            }
            sink.cancel();
            sink.queue_state(core.snapshot());
        }
        self.wake.notify_one();
    }

    /// プラットフォーム側で削除・BAN されたコメントを未読み上げキューから除き、
    /// 後着分も弾けるよう直近イベントとして記録する。
    pub fn remove_moderated(&self, sink: &dyn TtsSink, events: &[ModerationEvent]) {
        if events.is_empty() {
            return;
        }
        self.recent_moderation
            .lock()
            .unwrap()
            .record(events, Instant::now());
        let mut core = self.core.lock().unwrap();
        let removed = core.remove_where(|msg| events.iter().any(|e| e.matches(msg)));
        if removed > 0 {
            sink.queue_state(core.snapshot());
        }
    }

    /// 読み上げを切った枠のコメントを未読み上げキューから除き、除いた件数を返す。
    /// 通知は出さない(呼び出し側が設定ロックを放してから `emit_queue_state` する)。
    pub fn remove_disabled_channels(&self, cfg: &AppConfig) -> usize {
        self.core
            .lock()
            .unwrap()
            .remove_where(|msg| !channel_allows_tts(cfg, msg))
    }

    pub fn snapshot(&self) -> TtsQueueStatePayload {
        self.core.lock().unwrap().snapshot()
    }
}

pub struct WorkerSnapshot {
    runtime: TtsWorkerConfig,
    password: String,
    launch: Option<Request>,
}
impl WorkerSnapshot {
    pub(crate) fn with_launch(mut self, request: Option<Request>) -> Self {
        self.launch = request;
        self
    }
}
impl From<TtsWorkerConfig> for WorkerSnapshot {
    fn from(cfg: TtsWorkerConfig) -> Self {
        Self {
            runtime: cfg,
            password: String::new(),
            launch: None,
        }
    }
}
impl From<&AppConfig> for WorkerSnapshot {
    fn from(cfg: &AppConfig) -> Self {
        Self {
            runtime: TtsWorkerConfig {
                tts: cfg.tts.clone(),
                mascot: cfg.mascot.clone(),
            },
            password: cfg.credentials.assistant_seika_password.clone(),
            launch: None,
        }
    }
}

pub async fn run_tts_worker<S: Into<WorkerSnapshot>>(
    shared: Arc<TtsShared>,
    sink: Arc<dyn TtsSink>,
    mut dispatcher: TtsDispatcher,
    config_fn: impl Fn() -> S + Send + Sync,
    mut uniform_index: impl FnMut(usize) -> usize + Send,
    cancel: CancellationToken,
) {
    let mut warned_duration = false;
    'jobs: loop {
        if cancel.is_cancelled() {
            break;
        }
        if shared.held.load(std::sync::atomic::Ordering::Acquire) {
            tokio::select! {_=cancel.cancelled()=>break,_=shared.wake.notified()=>continue}
        }
        let WorkerSnapshot {
            runtime: TtsWorkerConfig { tts: cfg, mascot },
            password,
            launch: request,
        } = config_fn().into();
        let max_wait = (cfg.options.queue.max_wait_sec != 0)
            .then(|| Duration::from_secs(cfg.options.queue.max_wait_sec as u64));
        let recovery_cancel = cancel.child_token();
        let (popped, expired) = {
            let mut core = shared.core.lock().unwrap();
            let result = core.pop_fresh(shared.now(), max_wait);
            if result.0.is_some() {
                *shared.recovery.lock().unwrap() = Some(recovery_cancel.clone());
            }
            sink.queue_state(core.snapshot());
            result
        };
        shared.dropped(sink.as_ref(), expired);
        sink.waiting(popped.is_none());
        let Some(popped) = popped else {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = shared.wake.notified() => continue,
            }
        };
        let _registration = Registration(&shared);
        dispatcher.update_config(cfg);
        dispatcher.password = password;
        dispatcher.now = shared.clock.as_ref().map(|f| f());
        let Some((character, text)) =
            dispatcher.prepare_job(&popped.job.msg, &mascot, &mut uniform_index)
        else {
            continue;
        };
        let target = popped.job.target;
        let character = if let Some(test) = target {
            if !test.available(dispatcher.config.backend, &mascot) {
                continue;
            }
            test.character
        } else {
            sink.assigned(character);
            character
        };
        let wait_for_audio = async {
            loop {
                let until = {
                    let core = shared.core.lock().unwrap();
                    if !core.is_current(popped.epoch) {
                        return false;
                    }
                    core.play_until()
                };
                let Some(until) = until.filter(|t| *t > shared.now()) else {
                    return true;
                };
                sink.waiting(true);
                tokio::select! {
                    _=cancel.cancelled()=>return false,
                    _=shared.wake.notified()=>{},
                    _=tokio::time::sleep_until(until.into()),if shared.clock.is_none()=>{}
                }
            }
        };
        // 対象指定テストは先読みせず、先行 WAV の終了後に接続する。
        let wait_before_dispatch = target.is_some()
            || dispatcher.route(character, &mascot) == crate::config::TtsBackendKind::Bouyomi;
        tokio::pin!(wait_for_audio);
        if wait_before_dispatch && !wait_for_audio.as_mut().await {
            continue;
        }
        let comment = target.is_none()
            && !super::is_connection_test(&popped.job.msg)
            && !super::is_manual_text(&popped.job.msg);
        let mut recovery = Recovery {
            request: request.map(|request| request.for_comment(character)),
            app_cancel: cancel.clone(),
            cancel: recovery_cancel,
            started: false,
        };
        let output = {
            let speech = dispatcher.dispatch(
                &popped.job.msg,
                SpeakContext {
                    pending: popped.pending,
                },
                text,
                character,
                &mascot,
                target,
                comment.then_some(&mut recovery),
            );
            tokio::pin!(speech);
            loop {
                if !shared.core.lock().unwrap().is_current(popped.epoch) {
                    continue 'jobs;
                }
                tokio::select! {
                    _ = cancel.cancelled() => break 'jobs,
                    _ = shared.wake.notified() => {
                        // Enqueue と Notify の残 permit はキャンセルではない。
                        if !shared.core.lock().unwrap().is_current(popped.epoch) { continue 'jobs; }
                    }
                    output = &mut speech => break output,
                }
            }
        };
        let notices = dispatcher.take_notices();
        if matches!(output, SpeechOutput::WebSpeech(_)) {
            if let Some(gate) = sink.delivery_barrier() {
                gate.notified().await;
            }
        }
        if !wait_before_dispatch
            && matches!(output, SpeechOutput::Audio { .. })
            && !wait_for_audio.await
        {
            continue;
        }
        if cancel.is_cancelled() {
            break;
        }
        if matches!(output, SpeechOutput::Audio { duration: None, .. }) && !warned_duration {
            tracing::warn!("WAV 長を取得できないため読み上げの再生待ちを省略します");
            warned_duration = true;
        }
        // キャンセル側と同じロックで検証と送出を不可分にする。ここに await は置かない。
        let mut core = shared.core.lock().unwrap();
        if !core.is_current(popped.epoch)
            || cancel.is_cancelled()
            || (recovery.started && recovery.cancel.is_cancelled())
        {
            continue;
        }
        if let (Some(test), SpeechOutput::Nothing) = (target, &output) {
            sink.backend_notice(
                test.backend,
                "testFailed",
                "指定した音声でテスト読み上げに失敗しました".into(),
            );
        }
        for notice in notices {
            if let Some((backend, code)) = dispatcher.notice_metadata.take() {
                sink.backend_notice(backend, code, notice.message)
            } else {
                sink.notice(notice.level, notice.message)
            }
        }
        let reaction = popped.job.speaker_reaction;
        let react = || {
            if let (Some(router), Some(id), Some(r)) = (&shared.router, character, reaction) {
                router.push_speaker_reaction(id, r);
            }
        };
        match output {
            SpeechOutput::Audio {
                wav_base64,
                duration,
                amplitudes,
            } => {
                let wait = duration
                    .map(|d| d.saturating_add(Duration::from_millis(50)))
                    .unwrap_or_default();
                if core.try_begin_playback(popped.epoch, shared.now(), wait) {
                    let id = uuid::Uuid::new_v4();
                    if let (Some(router), Some(speaker)) = (&shared.router, character) {
                        router.register_audio(
                            id,
                            speaker,
                            super::wav::normalize_lip_sync_amplitudes(
                                amplitudes.as_deref().unwrap_or_default(),
                            ),
                            reaction,
                        );
                    }
                    if let Err(error) = sink.audio_with_envelope(super::AudioPayload {
                        utterance_id: id.to_string(),
                        wav_base64,
                        amplitudes: None,
                    }) {
                        if let Some(router) = &shared.router {
                            router.discard_audio(id);
                        }
                        tracing::warn!(%error,"tts-audio 送出失敗");
                    }
                }
            }
            SpeechOutput::WebSpeech(p) => match sink.web_speech(p) {
                Ok(()) => react(),
                Err(error) => tracing::warn!(%error,"tts-speak 送出失敗"),
            },
            SpeechOutput::Sent => react(),
            SpeechOutput::Nothing => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TtsBackendKind;
    use crate::tts::{voicevox::test_support::spawn_fake_engine, WebSpeechPayload};
    use axum::{extract::State, http::StatusCode, routing::post, Json, Router};
    use serde_json::json;
    use tokio::sync::Semaphore;

    #[test]
    fn pause_targets_preserve_endpoint_after_disabling_bouyomi() {
        let shared = TtsShared::default();
        let mut cfg = AppConfig::default();
        cfg.tts.backend = TtsBackendKind::Bouyomi;
        cfg.tts.options.bouyomi_host = " A ".into();
        cfg.tts.options.bouyomi_port = 50001;
        assert_eq!(
            shared.pause_target_endpoints(&cfg, true),
            [("A".into(), 50001)]
        );

        cfg.tts.backend = TtsBackendKind::None;
        assert!(shared.pause_target_endpoints(&cfg, true).is_empty());
        assert_eq!(
            shared.pause_target_endpoints(&cfg, false),
            [("A".into(), 50001)]
        );
        assert!(shared.pause_target_endpoints(&cfg, false).is_empty());
    }

    #[test]
    fn pause_targets_resume_each_endpoint_once_after_change() {
        let shared = TtsShared::default();
        let mut cfg = AppConfig::default();
        cfg.tts.backend = TtsBackendKind::Bouyomi;
        cfg.tts.options.bouyomi_host = "A".into();
        cfg.tts.options.bouyomi_port = 50001;
        shared.pause_target_endpoints(&cfg, true);
        cfg.tts.options.bouyomi_host = "B".into();
        cfg.tts.options.bouyomi_port = 50002;
        assert_eq!(
            shared.pause_target_endpoints(&cfg, true),
            [("B".into(), 50002)]
        );
        assert_eq!(
            shared.pause_target_endpoints(&cfg, false),
            [("A".into(), 50001), ("B".into(), 50002)]
        );
    }

    #[derive(Default)]
    struct Sink {
        audio: Mutex<Vec<Instant>>,
        audio_payloads: Mutex<Vec<String>>,
        speech: Mutex<Vec<String>>,
        notices: Mutex<Vec<String>>,
        cancels: Mutex<usize>,
    }
    impl TtsSink for Sink {
        fn audio(&self, payload: String) {
            self.audio_payloads.lock().unwrap().push(payload);
            self.audio.lock().unwrap().push(Instant::now());
        }
        fn web_speech(&self, p: WebSpeechPayload) -> Result<(), String> {
            self.speech.lock().unwrap().push(p.text);
            Ok(())
        }
        fn cancel(&self) {
            *self.cancels.lock().unwrap() += 1;
        }
        fn notice(&self, _: &'static str, message: String) {
            self.notices.lock().unwrap().push(message);
        }
        fn queue_state(&self, _: TtsQueueStatePayload) {}
    }
    fn msg_at(id: &str, ts: i64) -> ChatMessage {
        let mut m = msg(id);
        m.timestamp_ms = ts;
        m
    }
    #[test]
    fn moderated_late_arrivals_are_rejected_by_boundary_and_id() {
        use crate::model::Platform;
        let shared = TtsShared::default();
        let sink = Sink::default();
        shared.remove_moderated(
            &sink,
            &[
                ModerationEvent::ChatCleared {
                    platform: Platform::Twitch,
                    channel: "channel".into(),
                    before_ms: Some(100),
                },
                ModerationEvent::MessageDeleted {
                    platform: Platform::Twitch,
                    channel: "channel".into(),
                    message_id: "deleted".into(),
                },
            ],
        );
        // 境界以前のコメントが後から入ってきても読み上げない。
        assert_eq!(
            shared.enqueue(&sink, msg_at("old", 100), 64),
            PushResult::RejectedModerated
        );
        // MessageDeleted の後着分も弾く(ID 指定なので時刻は問わない)。
        assert_eq!(
            shared.enqueue(&sink, msg_at("deleted", 500), 64),
            PushResult::RejectedModerated
        );
        // 境界より新しいコメントは通常どおり。
        assert_eq!(
            shared.enqueue(&sink, msg_at("new", 101), 64),
            PushResult::Queued { dropped_oldest: 0 }
        );
    }
    #[test]
    fn recent_moderation_expires_per_entry_and_is_bounded() {
        use crate::model::Platform;
        let del = |id: &str| ModerationEvent::MessageDeleted {
            platform: Platform::Twitch,
            channel: "channel".into(),
            message_id: id.into(),
        };
        let t0 = Instant::now();
        let mut recent = RecentModeration::default();
        recent.record(&[del("old")], t0);
        recent.record(&[del("fresh")], t0 + Duration::from_secs(5));
        let later = t0 + RECENT_MODERATION_TTL + Duration::from_millis(1);
        assert!(!recent.blocks(&msg("old"), later));
        assert!(recent.blocks(&msg("fresh"), later));
        assert_eq!(recent.entries.len(), 1);
        // 上限超過は古い順に捨てる。
        let many: Vec<_> = (0..=RECENT_MODERATION_MAX)
            .map(|i| del(&format!("m{i}")))
            .collect();
        recent.record(&many, later);
        assert_eq!(recent.entries.len(), RECENT_MODERATION_MAX);
        assert!(!recent.blocks(&msg("fresh"), later));
        assert!(!recent.blocks(&msg("m0"), later));
        assert!(recent.blocks(&msg(&format!("m{RECENT_MODERATION_MAX}")), later));
    }
    fn msg(id: &str) -> ChatMessage {
        serde_json::from_value(json!({
            "id": id, "platform": "twitch", "channel": "channel",
            "author": {"id":"user", "name":"Alice"},
            "fragments": [{"type":"text", "text":id}], "kind":"normal", "timestampMs":0
        }))
        .unwrap()
    }
    fn config(url: &str) -> TtsConfig {
        let mut cfg = TtsConfig::default();
        cfg.backend = TtsBackendKind::Voicevox;
        cfg.options.voicevox_url = url.into();
        cfg.options.read_name = false;
        cfg
    }
    fn wav(ms: u32) -> Vec<u8> {
        let size = ms * 2;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + size).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1000u32.to_le_bytes());
        b.extend_from_slice(&2000u32.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&size.to_le_bytes());
        b.resize(44 + size as usize, 0);
        b
    }
    async fn until(mut f: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !f() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("condition timed out");
    }
    struct Running {
        shared: Arc<TtsShared>,
        sink: Arc<Sink>,
        cancel: CancellationToken,
        task: tokio::task::JoinHandle<()>,
    }
    impl Running {
        fn start(cfg: TtsConfig, shared: Arc<TtsShared>, sink: Arc<Sink>) -> Self {
            let cancel = CancellationToken::new();
            let task = tokio::spawn(run_tts_worker(
                shared.clone(),
                sink.clone(),
                TtsDispatcher::new(cfg.clone()),
                move || TtsWorkerConfig {
                    tts: cfg.clone(),
                    mascot: Default::default(),
                },
                |_| 0,
                cancel.clone(),
            ));
            Self {
                shared,
                sink,
                cancel,
                task,
            }
        }
        fn push(&self, id: &str) {
            self.shared.enqueue(self.sink.as_ref(), msg(id), 64);
        }
        async fn stop(self) {
            self.cancel.cancel();
            self.task.await.unwrap();
        }
    }
    mod seika_recovery {
        use super::*;
        use crate::tts::{
            queue::TestTarget,
            seika_launcher::tests::{setup, setup_with_options, use_saved_routing, Fake},
            TTS_TEST_MESSAGE_ID,
        };
        use axum::{http::HeaderMap, routing::get};
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

        #[derive(Default)]
        struct Api {
            posts: Mutex<Vec<serde_json::Value>>,
            probes: AtomicUsize,
            release: Notify,
        }
        async fn server(mode: &'static str) -> (String, Arc<Api>, tokio::task::JoinHandle<()>) {
            let api = Arc::new(Api::default());
            let app = Router::new()
                .route(
                    "/SAVE2/0",
                    post(
                        move |State(s): State<Arc<Api>>,
                              headers: HeaderMap,
                              Json(body): Json<serde_json::Value>| async move {
                            assert!(headers.contains_key("authorization"));
                            let count = {
                                let mut posts = s.posts.lock().unwrap();
                                posts.push(body);
                                posts.len()
                            };
                            match (mode, count) {
                                ("auth", _) => (StatusCode::UNAUTHORIZED, vec![]),
                                ("retry" | "resume", 2) => std::future::pending().await,
                                ("resume", 4) => {
                                    s.release.notified().await;
                                    (StatusCode::OK, wav(10))
                                }
                                ("recovery-503", 2) => (StatusCode::SERVICE_UNAVAILABLE, vec![]),
                                ("ready", 2) => (StatusCode::OK, wav(10)),
                                _ => (StatusCode::NOT_FOUND, vec![]),
                            }
                        },
                    ),
                )
                .route(
                    "/AVATOR2",
                    get(
                        move |State(s): State<Arc<Api>>, headers: HeaderMap| async move {
                            assert!(headers.contains_key("authorization"));
                            let n = s.probes.fetch_add(1, SeqCst);
                            match mode {
                                "probe" => std::future::pending().await,
                                "probe-auth" => (StatusCode::FORBIDDEN, Json(json!({}))),
                                "retry" | "recovery-503" => {
                                    (StatusCode::OK, Json(json!([{"cid":0}])))
                                }
                                "ready" if n > 0 => (StatusCode::OK, Json(json!({"0":{}}))),
                                _ => (StatusCode::OK, Json(json!([{"cid":1}]))),
                            }
                        },
                    ),
                )
                .with_state(api.clone());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            (url, api, task)
        }

        fn start(url: &str, mismatch: bool) -> (tempfile::TempDir, Running, Arc<Fake>) {
            let (dir, mut cfg, mut request, os) = setup(url);
            use_saved_routing(&mut request, cfg.clone());
            if mismatch {
                cfg.tts.options.assistant_seika_username = "preview".into();
            }
            cfg.tts
                .options
                .assistant_seika_effects
                .insert("pitch".into(), 1.2);
            (dir, start_worker(cfg, request), os)
        }

        fn start_worker(cfg: AppConfig, request: Request) -> Running {
            let shared = Arc::new(TtsShared::default());
            let sink = Arc::new(Sink::default());
            let cancel = CancellationToken::new();
            let task = tokio::spawn(run_tts_worker(
                shared.clone(),
                sink.clone(),
                TtsDispatcher::new(cfg.tts.clone()),
                move || WorkerSnapshot::from(&cfg).with_launch(Some(request.clone())),
                |_| 0,
                cancel.clone(),
            ));
            Running {
                shared,
                sink,
                cancel,
                task,
            }
        }

        #[tokio::test]
        async fn preview_cannot_launch_seika_for_a_character_saved_as_voicevox() {
            use tokio::io::AsyncReadExt;

            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let (_dir, mut saved, mut request, os) = setup(&url);
            let id = MascotId::Zundamon;
            saved.mascot.characters[id].enabled = true;
            saved.mascot.characters[id].tts_backend = Some(TtsBackendKind::Voicevox);
            use_saved_routing(&mut request, saved.clone());
            let mut preview = saved;
            preview.mascot.characters[id].tts_backend = Some(TtsBackendKind::AssistantSeika);
            let r = start_worker(preview, request);

            r.push("preview");
            tokio::time::timeout(Duration::from_secs(5), async {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request_line = Vec::new();
                while !request_line.ends_with(b"\r\n") {
                    request_line.push(socket.read_u8().await.unwrap());
                }
                assert!(request_line.starts_with(b"POST /SAVE2/0 "));
                // Close the connection before sending any response headers.
            })
            .await
            .unwrap();
            drop(listener);
            until(|| r.sink.speech.lock().unwrap().len() == 1).await;
            assert_eq!(os.checks.load(SeqCst), 0);
            assert!(os.spawns.lock().unwrap().is_empty());
            r.stop().await;
        }

        #[tokio::test]
        async fn reachable_seika_starts_only_editor_then_retries_identical_cid_zero() {
            let (url, api, task) = server("ready").await;
            let (_dir, r, os) = start(&url, false);
            let mut gift = msg("gift");
            gift.kind = crate::model::MessageKind::SuperChat;
            r.shared.enqueue(&*r.sink, gift, 64);
            until(|| r.sink.audio.lock().unwrap().len() == 1).await;
            assert_eq!(api.probes.load(SeqCst), 2);
            {
                let posts = api.posts.lock().unwrap();
                assert_eq!(posts.len(), 2);
                assert_eq!(posts[0], posts[1]);
                assert_eq!(posts[1]["effects"]["pitch"], 1.2);
            }
            assert_eq!(os.spawns.lock().unwrap().len(), 1);
            assert!(os.spawns.lock().unwrap()[0].ends_with("音 声.EXE"));
            assert!(r.sink.speech.lock().unwrap().is_empty());
            assert!(r.sink.notices.lock().unwrap().is_empty());
            r.stop().await;
            task.abort();
        }

        #[tokio::test]
        async fn recovery_503_falls_back_without_a_third_save2() {
            let (url, api, task) = server("recovery-503").await;
            let (_dir, r, _) = start(&url, false);
            r.push("cold");
            until(|| r.sink.speech.lock().unwrap().len() == 1).await;
            assert_eq!(api.probes.load(SeqCst), 1);
            assert_eq!(api.posts.lock().unwrap().len(), 2);
            r.stop().await;
            task.abort();
        }

        #[tokio::test]
        async fn missing_seika_ctl_falls_back_once_at_eight_seconds() {
            for explicit in [false, true] {
                let (_dir, cfg, mut request, os) =
                    setup_with_options("http://127.0.0.1:1", |dir, options| {
                        options.voiceroid2_path.clear();
                        if explicit {
                            options.seika_ctl_path = dir.join("missing.exe").display().to_string();
                        }
                    });
                use_saved_routing(&mut request, cfg.clone());
                let notice = Arc::new(Notify::new());
                let sent = notice.clone();
                let r = start_worker(cfg, request.with_notice(move |_| sent.notify_one()));
                r.push("cold");
                tokio::time::timeout(Duration::from_secs(5), notice.notified())
                    .await
                    .unwrap();

                tokio::time::pause();
                tokio::time::advance(Duration::from_secs(7)).await;
                assert!(r.shared.recovery.lock().unwrap().is_some());
                assert!(r.sink.speech.lock().unwrap().is_empty());
                tokio::time::advance(Duration::from_secs(1)).await;
                tokio::time::resume();
                tokio::time::timeout(
                    Duration::from_secs(1),
                    until(|| r.shared.recovery.lock().unwrap().is_none()),
                )
                .await
                .unwrap();
                assert_eq!(r.sink.speech.lock().unwrap().len(), 1);
                assert!(os.stages().is_empty());
                r.stop().await;
            }
        }

        #[tokio::test]
        async fn cold_comment_expires_at_eight_seconds_while_shared_control_finishes() {
            for concurrent_background in [false, true] {
                let (_dir, mut cfg, mut request, os) = setup("http://127.0.0.1:1");
                crate::tts::seika_launcher::tests::ctl_only(&mut cfg, &mut request);
                use_saved_routing(&mut request, cfg.clone());
                os.hang_control();
                let r = start_worker(cfg, request.clone());
                r.push("cold");
                until(|| os.active()).await;
                let cancel = r.cancel.clone();
                let background = tokio::spawn(async move {
                    if concurrent_background {
                        request.background(&cancel, |_| panic!()).await;
                    }
                });
                tokio::time::pause();
                tokio::time::advance(Duration::from_secs(7)).await;
                assert!(r.shared.recovery.lock().unwrap().is_some());
                tokio::time::advance(Duration::from_secs(1)).await;
                tokio::time::resume();
                tokio::time::timeout(
                    Duration::from_secs(1),
                    until(|| r.shared.recovery.lock().unwrap().is_none()),
                )
                .await
                .unwrap();
                assert!(os.active());
                assert!(!concurrent_background || !background.is_finished());
                os.release_control();
                until(|| os.stages().len() == 3 && !os.active()).await;
                assert_eq!(os.stages(), ["waitboot 20", "prodscan", "boothttp"]);
                assert!(r.sink.audio.lock().unwrap().is_empty());
                assert!(r.sink.speech.lock().unwrap().is_empty());
                r.stop().await;
                background.await.unwrap();
            }
        }

        #[tokio::test]
        async fn comment_interrupt_stops_playback_but_only_shutdown_stops_control() {
            for action in ["skip", "clear", "pause", "shutdown"] {
                let (_dir, mut cfg, mut request, os) = setup("http://127.0.0.1:1");
                crate::tts::seika_launcher::tests::ctl_only(&mut cfg, &mut request);
                use_saved_routing(&mut request, cfg.clone());
                os.hang_control();
                let r = start_worker(cfg, request);
                r.push("cold");
                until(|| os.active()).await;
                match action {
                    "skip" => r.shared.skip_current(&*r.sink),
                    "clear" => r.shared.clear(&*r.sink),
                    "pause" => r.shared.set_paused(&*r.sink, true),
                    _ => r.cancel.cancel(),
                }
                until(|| r.shared.recovery.lock().unwrap().is_none()).await;
                if action == "shutdown" {
                    until(|| !os.active()).await;
                    assert_eq!(os.stages(), ["waitboot 20"]);
                } else {
                    assert!(os.active());
                    os.release_control();
                    until(|| os.stages().len() == 3 && !os.active()).await;
                    assert_eq!(os.stages(), ["waitboot 20", "prodscan", "boothttp"]);
                }
                assert!(r.sink.audio.lock().unwrap().is_empty());
                assert!(r.sink.speech.lock().unwrap().is_empty());
                r.stop().await;
            }
        }

        #[tokio::test]
        async fn control_only_404_retries_cid_zero_in_fifo_without_cli() {
            let (url, api, task) = server("ready").await;
            let (_dir, mut cfg, mut request, os) = setup(&url);
            crate::tts::seika_launcher::tests::ctl_only(&mut cfg, &mut request);
            use_saved_routing(&mut request, cfg.clone());
            let r = start_worker(cfg, request);
            r.push("first");
            r.push("second");
            until(|| r.sink.audio.lock().unwrap().len() == 1).await;
            until(|| api.posts.lock().unwrap().len() == 4).await;
            until(|| r.sink.speech.lock().unwrap().len() == 1).await;
            {
                let posts = api.posts.lock().unwrap();
                assert!(posts[0]["talktext"].as_str().unwrap().contains("first"));
                assert!(posts[2]["talktext"].as_str().unwrap().contains("second"));
                assert_eq!(posts[0], posts[1]);
                assert_eq!(posts[2], posts[3]);
            }
            assert!(os.stages().is_empty());
            r.stop().await;
            task.abort();
        }

        #[tokio::test]
        async fn early_disconnect_starts_both_and_skip_stops_polling() {
            use tokio::io::AsyncReadExt;
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let (_dir, r, os) = start(&url, false);
            r.push("cold");
            for expected in ["POST /SAVE2/0", "GET /AVATOR2", "GET /AVATOR2"] {
                let (mut socket, _) =
                    tokio::time::timeout(Duration::from_secs(3), listener.accept())
                        .await
                        .unwrap()
                        .unwrap();
                let mut bytes = Vec::new();
                while !bytes.ends_with(b"\r\n\r\n") {
                    bytes.push(socket.read_u8().await.unwrap());
                }
                assert!(String::from_utf8(bytes).unwrap().starts_with(expected));
            }
            assert_eq!(os.spawns.lock().unwrap().len(), 2);
            r.shared.skip_current(&*r.sink);
            until(|| r.shared.recovery.lock().unwrap().is_none()).await;
            assert!(r.sink.speech.lock().unwrap().is_empty());
            assert!(r.sink.notices.lock().unwrap().is_empty());
            r.stop().await;
        }

        #[tokio::test]
        async fn tests_manual_auth_and_preview_never_start_processes() {
            for mode in ["auth", "preview", "tests", "probe-auth"] {
                let (url, api, task) = server(mode).await;
                let (_dir, r, os) = start(&url, mode == "preview");
                if mode == "tests" {
                    let test =
                        || crate::system_tts_message(TTS_TEST_MESSAGE_ID.into(), "test".into(), 0);
                    r.shared.push_job(
                        test(),
                        64,
                        None,
                        Some(TestTarget {
                            backend: TtsBackendKind::AssistantSeika,
                            character: None,
                        }),
                    );
                    r.shared.enqueue(&*r.sink, test(), 64);
                    r.shared.enqueue(
                        &*r.sink,
                        crate::system_tts_message("tts-text-10".into(), "manual".into(), 0),
                        64,
                    );
                    until(|| r.sink.speech.lock().unwrap().len() == 2).await;
                    assert_eq!(r.sink.notices.lock().unwrap().len(), 2);
                    assert_eq!(api.posts.lock().unwrap().len(), 3);
                } else {
                    r.push("normal");
                    until(|| r.sink.speech.lock().unwrap().len() == 1).await;
                    assert_eq!(api.posts.lock().unwrap().len(), 1);
                    assert_eq!(r.sink.notices.lock().unwrap().len(), 1);
                }
                let expected = usize::from(mode == "probe-auth");
                assert_eq!(api.probes.load(SeqCst), expected);
                assert_eq!(os.checks.load(SeqCst), expected);
                r.stop().await;
                task.abort();
            }
        }

        #[tokio::test]
        async fn skip_clear_pause_and_shutdown_interrupt_recovery_including_prefetch() {
            for (mode, control) in [
                ("probe", "skip"),
                ("sleep", "clear"),
                ("retry", "pause"),
                ("probe", "shutdown"),
                ("retry", "skip"),
            ] {
                let (url, api, task) = server(mode).await;
                let (_dir, r, _) = start(&url, false);
                if control == "skip" {
                    assert!(r.shared.core.lock().unwrap().try_begin_playback(
                        0,
                        Instant::now(),
                        Duration::from_secs(30)
                    ));
                }
                r.push("interrupt");
                until(|| api.probes.load(SeqCst) > 0).await;
                if mode == "sleep" {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
                if mode == "retry" {
                    until(|| api.posts.lock().unwrap().len() == 2).await;
                }
                match control {
                    "skip" => r.shared.skip_current(&*r.sink),
                    "clear" => r.shared.clear(&*r.sink),
                    "pause" => r.shared.set_paused(&*r.sink, true),
                    _ => r.cancel.cancel(),
                }
                until(|| r.shared.recovery.lock().unwrap().is_none()).await;
                assert!(r.sink.speech.lock().unwrap().is_empty());
                assert!(r.sink.audio.lock().unwrap().is_empty());
                assert!(r.sink.notices.lock().unwrap().is_empty());
                r.stop().await;
                task.abort();
            }
        }

        #[tokio::test]
        async fn skipped_job_leaves_only_the_remaining_time_to_the_next_job() {
            let (url, api, task) = server("sleep").await;
            let (_dir, r, os) = start(&url, false);
            r.push("first");
            until(|| api.probes.load(SeqCst) > 0).await;
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(6)).await;
            r.shared.skip_current(&*r.sink);
            until(|| r.shared.recovery.lock().unwrap().is_none()).await;
            let probes = api.probes.load(SeqCst);
            r.push("second");
            until(|| api.probes.load(SeqCst) > probes).await;
            tokio::time::advance(Duration::from_secs(2)).await;
            until(|| r.sink.speech.lock().unwrap().len() == 1).await;
            assert_eq!(api.posts.lock().unwrap().len(), 3);
            assert_eq!(os.spawns.lock().unwrap().len(), 1);
            r.stop().await;
            task.abort();
        }

        #[tokio::test]
        async fn skip_during_retry_after_cutoff_leaves_time_for_the_next_comment() {
            let (url, api, task) = server("resume").await;
            let (_dir, r, os) = start(&url, false);
            r.push("first");
            until(|| api.probes.load(SeqCst) > 0).await;
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(8)).await;
            until(|| api.posts.lock().unwrap().len() == 2).await;

            tokio::time::advance(Duration::from_millis(500)).await;
            r.shared.skip_current(&*r.sink);
            until(|| r.shared.recovery.lock().unwrap().is_none()).await;
            tokio::time::advance(Duration::from_millis(100)).await;
            // Keep virtual time from racing ahead of the real loopback response.
            tokio::time::resume();
            r.push("second");
            until(|| api.posts.lock().unwrap().len() >= 4).await;
            tokio::time::sleep(Duration::from_secs(1)).await;
            api.release.notify_one();
            until(|| r.sink.audio.lock().unwrap().len() == 1).await;

            assert!(r.sink.speech.lock().unwrap().is_empty());
            assert!(r.sink.notices.lock().unwrap().is_empty());
            assert_eq!(os.spawns.lock().unwrap().len(), 1);
            {
                let posts = api.posts.lock().unwrap();
                assert_eq!(posts.len(), 4);
                assert_eq!(posts[0], posts[1]);
                assert_eq!(posts[2], posts[3]);
            }
            r.stop().await;
            task.abort();
        }

        #[tokio::test]
        async fn exhausted_window_caps_retry_and_burst_jobs_only_attempt_once() {
            for mode in ["sleep", "retry"] {
                let (url, api, task) = server(mode).await;
                let (_dir, r, os) = start(&url, false);
                r.push("one");
                until(|| api.probes.load(SeqCst) > 0).await;
                if mode == "retry" {
                    until(|| api.posts.lock().unwrap().len() == 2).await;
                }
                tokio::time::pause();
                // Advance only after the real loopback server has received the first probe.
                tokio::time::advance(Duration::from_secs(8)).await;
                if mode == "sleep" {
                    until(|| api.posts.lock().unwrap().len() == 2).await;
                }
                tokio::time::advance(Duration::from_millis(2010)).await;
                until(|| r.sink.speech.lock().unwrap().len() == 1).await;
                r.push("two");
                r.push("three");
                until(|| r.sink.speech.lock().unwrap().len() == 3).await;
                assert_eq!(api.posts.lock().unwrap().len(), 4);
                assert_eq!(os.spawns.lock().unwrap().len(), 1);
                assert_eq!(r.sink.notices.lock().unwrap().len(), 1);
                r.stop().await;
                task.abort();
                tokio::time::resume();
            }
        }
    }
    struct Gate {
        entered: Notify,
        release: Semaphore,
        calls: Mutex<usize>,
        fail: bool,
    }
    async fn gated_engine(fail: bool) -> (String, Arc<Gate>, tokio::task::JoinHandle<()>) {
        let gate = Arc::new(Gate {
            entered: Notify::new(),
            release: Semaphore::new(0),
            calls: Mutex::new(0),
            fail,
        });
        let app = Router::new()
            .route(
                "/audio_query",
                post(|| async { Json(json!({"speedScale":1.0})) }),
            )
            .route(
                "/synthesis",
                post(|State(g): State<Arc<Gate>>| async move {
                    let first = {
                        let mut n = g.calls.lock().unwrap();
                        *n += 1;
                        *n == 1
                    };
                    if first {
                        g.entered.notify_one();
                        g.release.acquire().await.unwrap().forget();
                    }
                    if g.fail {
                        (StatusCode::INTERNAL_SERVER_ERROR, Vec::new())
                    } else {
                        {
                            let mut audio = wav(1);
                            *audio.last_mut().unwrap() = if first { 1 } else { 2 };
                            (StatusCode::OK, audio)
                        }
                    }
                }),
            )
            .with_state(gate.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (url, gate, task)
    }
    async fn cancellation_case(action: &str, fail: bool) {
        let (url, gate, server) = gated_engine(fail).await;
        let r = Running::start(config(&url), Arc::default(), Arc::default());
        r.push("first");
        tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
            .await
            .unwrap();
        r.push("second");
        if action == "skip" {
            r.push("third");
        }
        match action {
            "clear" => r.shared.clear(r.sink.as_ref()),
            "skip" => r.shared.skip_current(r.sink.as_ref()),
            "pause" => {
                r.shared.set_paused(r.sink.as_ref(), true);
                assert_eq!(
                    r.shared.enqueue(r.sink.as_ref(), msg("rejected"), 64),
                    PushResult::RejectedPaused
                );
            }
            _ => unreachable!(),
        }
        gate.release.add_permits(1);
        // With the first request released, the worker must still gate its result.
        if action == "pause" {
            tokio::time::sleep(Duration::from_millis(30)).await;
            assert!(r.sink.audio.lock().unwrap().is_empty());
            assert!(r.sink.speech.lock().unwrap().is_empty());
            r.shared.set_paused(r.sink.as_ref(), false);
        }
        if action != "skip" {
            r.push("next");
        }
        if fail {
            until(|| r.sink.speech.lock().unwrap().len() == 1).await;
            assert_eq!(*r.sink.speech.lock().unwrap(), ["next"]);
        } else {
            let expected = if action == "skip" { 2 } else { 1 };
            until(|| r.sink.audio.lock().unwrap().len() == expected).await;
            let mut audio = wav(1);
            *audio.last_mut().unwrap() = 2;
            let expected_payload = crate::tts::voicevox::base64_encode::encode(&audio);
            assert!(r
                .sink
                .audio_payloads
                .lock()
                .unwrap()
                .iter()
                .all(|p| p == &expected_payload));
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            r.sink.audio.lock().unwrap().len(),
            if action == "skip" {
                2
            } else {
                usize::from(!fail)
            }
        );
        assert_eq!(
            *gate.calls.lock().unwrap(),
            if action == "skip" { 3 } else { 2 }
        );
        assert_eq!(*r.sink.cancels.lock().unwrap(), 1);
        r.stop().await;
        server.abort();
    }
    #[tokio::test]
    async fn cancel_during_synthesis_emits_no_audio() {
        cancellation_case("clear", false).await;
    }
    #[tokio::test]
    async fn skip_during_synthesis_drops_only_that_item() {
        cancellation_case("skip", false).await;
    }
    #[tokio::test]
    async fn pause_during_synthesis_emits_no_audio_and_rejects_new() {
        cancellation_case("pause", false).await;
    }
    #[tokio::test]
    async fn fallback_webspeech_is_not_emitted_after_clear() {
        cancellation_case("clear", true).await;
    }

    #[tokio::test]
    async fn second_audio_waits_for_first_duration() {
        let fake = spawn_fake_engine().await;
        fake.state.lock().unwrap().wav = wav(200);
        let r = Running::start(config(&fake.url), Arc::default(), Arc::default());
        r.push("first");
        r.push("second");
        until(|| r.sink.audio.lock().unwrap().len() == 2).await;
        let times = r.sink.audio.lock().unwrap().clone();
        // 50ms の余裕は IPC 送出時間も吸収するため、WAV 長の下限を検証する。
        assert!(times[1].duration_since(times[0]) >= Duration::from_millis(200));
        r.stop().await;
    }
    #[tokio::test]
    async fn skip_during_playback_releases_next_immediately() {
        let fake = spawn_fake_engine().await;
        fake.state.lock().unwrap().wav = wav(5000);
        let r = Running::start(config(&fake.url), Arc::default(), Arc::default());
        r.push("first");
        r.push("second");
        until(|| {
            r.sink.audio.lock().unwrap().len() == 1
                && fake.state.lock().unwrap().syntheses.len() == 2
        })
        .await;
        let skipped = Instant::now();
        r.shared.skip_current(r.sink.as_ref());
        until(|| r.sink.audio.lock().unwrap().len() == 2).await;
        assert!(skipped.elapsed() < Duration::from_secs(2));
        assert_eq!(*r.sink.cancels.lock().unwrap(), 1);
        r.stop().await;
    }
    #[tokio::test]
    async fn expired_items_are_skipped_oldest_first() {
        let fake = spawn_fake_engine().await;
        let shared = Arc::new(TtsShared::default());
        let sink = Arc::new(Sink::default());
        for (id, age) in [("old1", 10), ("old2", 5), ("fresh", 0)] {
            shared.core.lock().unwrap().push(
                TtsJob {
                    target: None,
                    speaker_reaction: None,
                    msg: msg(id),
                    item: TtsQueueItem::from_message(&msg(id)),
                    enqueued_at: Instant::now() - Duration::from_secs(age),
                },
                64,
            );
        }
        let mut cfg = config(&fake.url);
        cfg.options.queue.max_wait_sec = 1;
        let r = Running::start(cfg, shared, sink);
        until(|| r.sink.audio.lock().unwrap().len() == 1).await;
        let queries = fake.state.lock().unwrap().queries.clone();
        assert_eq!(
            queries.iter().map(|q| q.0.as_str()).collect::<Vec<_>>(),
            ["fresh"]
        );
        assert_eq!(r.sink.notices.lock().unwrap().len(), 1);
        assert!(r.sink.notices.lock().unwrap()[0].contains("2 件"));
        r.stop().await;
    }
    #[tokio::test]
    async fn queue_overflow_drops_oldest_and_keeps_newest() {
        let fake = spawn_fake_engine().await;
        let shared = Arc::new(TtsShared::default());
        let sink = Arc::new(Sink::default());
        for id in ["old1", "old2", "new1", "new2"] {
            shared.enqueue(sink.as_ref(), msg(id), 2);
        }
        assert_eq!(sink.notices.lock().unwrap().len(), 1); // 30 秒スロットル
        let r = Running::start(config(&fake.url), shared, sink);
        until(|| r.sink.audio.lock().unwrap().len() == 2).await;
        let queries = fake.state.lock().unwrap().queries.clone();
        assert_eq!(
            queries.iter().map(|q| q.0.as_str()).collect::<Vec<_>>(),
            ["new1", "new2"]
        );
        r.stop().await;
    }
    #[tokio::test]
    async fn pending_count_reaches_auto_speed() {
        let fake = spawn_fake_engine().await;
        let shared = Arc::new(TtsShared::default());
        let sink = Arc::new(Sink::default());
        for id in ["first", "second", "third"] {
            shared.enqueue(sink.as_ref(), msg(id), 64);
        }
        let mut cfg = config(&fake.url);
        cfg.options.auto_speed.enabled = true;
        cfg.options.auto_speed.queue_threshold = 0;
        cfg.options.auto_speed.per_queued = 0.2;
        cfg.options.auto_speed.length_threshold = 0;
        cfg.options.auto_speed.max_speed = 2.0;
        let r = Running::start(cfg, shared, sink);
        until(|| r.sink.audio.lock().unwrap().len() == 3).await;
        let speeds: Vec<f64> = fake
            .state
            .lock()
            .unwrap()
            .syntheses
            .iter()
            .map(|(_, q)| q["speedScale"].as_f64().unwrap())
            .collect();
        for (actual, expected) in speeds.iter().zip([1.4, 1.2, 1.0]) {
            assert!((actual - expected).abs() < 0.0001);
        }
        r.stop().await;
    }
}
