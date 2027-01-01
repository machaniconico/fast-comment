use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, EventTarget, Manager, State, WebviewWindow};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::{reaction, window, MascotReaction};
use crate::{
    config::{MascotId, MascotReactionMode},
    tts::worker::TtsMascotRouter,
};
use crate::{model::ChatMessage, moderation::Verdict, tts::wav::MAX_AMPLITUDE_POINTS};
use std::{collections::VecDeque, sync::Arc};
use uuid::Uuid;

const FRAME_INTERVAL: Duration = Duration::from_millis(16);
const MAX_REACTIONS: usize = 3;

#[derive(Debug, PartialEq, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MascotLipSync {
    pub utterance_id: String,
    pub amplitudes: Vec<u8>,
    pub position_ms: u32,
}

#[derive(Debug, PartialEq, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MascotFrame {
    pub sequence: u64,
    pub generation: u64,
    pub expression_epoch: u64,
    pub reactions: Vec<reaction::MascotReaction>,
    // Missing means unchanged. Null closes the mouth.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lip_sync: Option<Option<MascotLipSync>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MascotPlaybackStatus {
    Playing,
    Waiting,
    Ended,
    Error,
    Canceled,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub struct MascotPlayback {
    pub utterance_id: String,
    pub status: MascotPlaybackStatus,
    #[serde(default)]
    pub amplitudes: Vec<u8>,
    #[serde(default)]
    pub position_ms: u32,
}

#[derive(Default)]
struct Pending {
    has_model: bool,
    expressions_enabled: bool,
    visible: bool,
    generation: u64,
    expression_epoch: u64,
    sequence: u64,
    reactions: u8,
    lip_sync: Option<Option<(MascotLipSync, Instant)>>,
}

impl Pending {
    fn queue_reaction(&mut self, reaction: MascotReaction) {
        let reaction = if self.expressions_enabled {
            reaction
        } else {
            MascotReaction::Nod
        };
        self.reactions |= 1 << reaction as u8;
    }

    fn take(&mut self, now: Instant) -> Option<MascotFrame> {
        if self.reactions == 0 && self.lip_sync.is_none() {
            return None;
        }
        let bits = std::mem::take(&mut self.reactions);
        self.sequence += 1;
        Some(MascotFrame {
            sequence: self.sequence,
            generation: self.generation,
            expression_epoch: self.expression_epoch,
            reactions: reaction::MascotReaction::PRIORITY
                .into_iter()
                .filter(|reaction| bits & (1 << *reaction as u8) != 0)
                .take(MAX_REACTIONS)
                .collect(),
            lip_sync: self.lip_sync.take().map(|lip| {
                lip.map(|(mut lip, start)| {
                    let elapsed = u32::try_from(now.saturating_duration_since(start).as_millis())
                        .unwrap_or(u32::MAX);
                    lip.position_ms = lip.position_ms.saturating_add(elapsed);
                    lip
                })
            }),
        })
    }
}

struct Utterance {
    id: Uuid,
    speaker: MascotId,
    amplitudes: Vec<u8>,
    reaction: Option<MascotReaction>,
    playing: bool,
}

#[derive(Default)]
pub struct MascotFrameRouter {
    rows: [Pending; MascotId::ALL.len()],
    waiting: VecDeque<Utterance>,
    current: Option<Utterance>,
}

impl MascotFrameRouter {
    pub(crate) fn registrations(&self) -> usize {
        self.waiting.len() + usize::from(self.current.is_some())
    }
    pub(crate) fn registration(&self, id: &str) -> serde_json::Value {
        self.current
            .iter()
            .chain(&self.waiting)
            .find(|u| u.id.to_string() == id)
            .map(|u| serde_json::json!({"character":u.speaker,"amplitudes":u.amplitudes}))
            .unwrap_or_default()
    }
    pub fn update_window(&mut self, snapshot: &window::MascotSnapshot) {
        let id = snapshot.character;
        let row = &mut self.rows[id as usize];
        let visible = snapshot.enabled && snapshot.visible;
        row.has_model = snapshot.model_id.is_some();
        if row.generation == snapshot.generation && row.visible == visible {
            row.expression_epoch = snapshot.expression_epoch;
            row.expressions_enabled = snapshot.expressions_enabled;
            if !row.expressions_enabled && row.reactions != 0 {
                row.reactions = 1 << MascotReaction::Nod as u8;
            }
            return;
        }
        *row = Pending {
            has_model: snapshot.model_id.is_some(),
            expressions_enabled: snapshot.expressions_enabled,
            visible,
            generation: snapshot.generation,
            expression_epoch: snapshot.expression_epoch,
            sequence: row.sequence,
            ..Default::default()
        };
        // 登録は現在の世代だけ。ピン変更では破棄しない。
        self.waiting.retain(|u| u.speaker != id);
        if self.current.as_ref().is_some_and(|u| u.speaker == id) {
            self.current = None;
        }
    }

    pub fn push_reaction(
        &mut self,
        mode: MascotReactionMode,
        speaker: Option<MascotId>,
        reaction: MascotReaction,
    ) {
        for id in MascotId::ALL {
            let row = &mut self.rows[id as usize];
            if row.visible
                && (if mode == MascotReactionMode::AllVisible {
                    row.has_model
                } else {
                    speaker == Some(id)
                })
            {
                row.queue_reaction(reaction);
            }
        }
    }

    pub fn register_audio(
        &mut self,
        id: Uuid,
        speaker: MascotId,
        amplitudes: Vec<u8>,
        reaction: Option<MascotReaction>,
    ) -> bool {
        if !self.rows[speaker as usize].visible
            || amplitudes.len() > MAX_AMPLITUDE_POINTS
            || (amplitudes.is_empty() && reaction.is_none())
            || self.current.iter().chain(&self.waiting).any(|u| u.id == id)
        {
            return false;
        }
        if self.waiting.len() == 50 {
            self.waiting.pop_front();
        }
        self.waiting.push_back(Utterance {
            id,
            speaker,
            amplitudes,
            reaction,
            playing: false,
        });
        true
    }

    fn close(&mut self) {
        if let Some(u) = &mut self.current {
            if std::mem::take(&mut u.playing) {
                self.rows[u.speaker as usize].lip_sync = Some(None);
            }
        }
    }

    pub fn discard_audio(&mut self, id: Uuid) {
        self.waiting.retain(|u| u.id != id);
        if self.current.as_ref().is_some_and(|u| u.id == id) {
            self.close();
            self.current = None;
        }
    }

    pub fn cancel(&mut self) {
        self.close();
        self.current = None;
        self.waiting.clear();
    }

    // WebView はバッファ待ちなしで playing を報告することもある。
    pub(crate) fn report_playback(
        &mut self,
        event: MascotPlayback,
        now: Instant,
    ) -> Result<(), String> {
        let id = Uuid::parse_str(&event.utterance_id).map_err(|_| "発話 ID が不正です")?;
        let waiting = matches!(event.status, MascotPlaybackStatus::Waiting);
        if matches!(event.status, MascotPlaybackStatus::Playing)
            && self.current.is_none()
            && self.waiting.front().is_some_and(|u| u.id == id)
            && event.amplitudes.len() <= MAX_AMPLITUDE_POINTS
        {
            self.current = self.waiting.pop_front();
        }
        self.playback(event, now)?;
        if waiting {
            if let Some(u) = self.current.as_ref().filter(|u| u.id == id) {
                self.rows[u.speaker as usize].lip_sync = Some(None);
            }
        }
        Ok(())
    }

    pub fn playback(&mut self, event: MascotPlayback, now: Instant) -> Result<(), String> {
        use MascotPlaybackStatus::*;
        let id = Uuid::parse_str(&event.utterance_id).map_err(|_| "発話 ID が不正です")?;
        if event.amplitudes.len() > MAX_AMPLITUDE_POINTS {
            return Err("振幅データが上限を超えています".into());
        }
        match event.status {
            Waiting => {
                if self.current.as_ref().is_some_and(|u| u.id == id) {
                    self.close();
                } else if let Some(index) = self.waiting.iter().position(|u| u.id == id) {
                    self.close();
                    self.waiting.drain(..index);
                    self.current = self.waiting.pop_front();
                }
            }
            Playing => {
                if let Some(u) = self.current.as_mut().filter(|u| u.id == id) {
                    let row = &mut self.rows[u.speaker as usize];
                    if let Some(r) = u.reaction.take() {
                        row.queue_reaction(r);
                    }
                    if !u.amplitudes.is_empty() {
                        u.playing = true;
                        row.lip_sync = Some(Some((
                            MascotLipSync {
                                utterance_id: id.to_string(),
                                amplitudes: u.amplitudes.clone(),
                                position_ms: event.position_ms,
                            },
                            now,
                        )));
                    }
                }
            }
            Ended | Error | Canceled => self.discard_audio(id),
        }
        Ok(())
    }

    pub fn take_frames(&mut self, now: Instant) -> Vec<(MascotId, MascotFrame)> {
        MascotId::ALL
            .into_iter()
            .filter_map(|id| self.rows[id as usize].take(now).map(|frame| (id, frame)))
            .collect()
    }
}

#[derive(Default)]
pub(crate) struct Frames {
    pub(crate) pending: Mutex<MascotFrameRouter>,
    ready: Notify,
}

impl Frames {
    pub(super) fn update_window(&self, snapshot: &window::MascotSnapshot) {
        self.pending.lock().unwrap().update_window(snapshot);
    }
}

impl TtsMascotRouter for Frames {
    fn react_to_visible_comment(&self, msg: &ChatMessage, verdict: &Verdict) {
        let mut router = self.pending.lock().unwrap();
        if router.rows.iter().any(|r| r.visible) {
            if let Some(r) = reaction::classify_reaction(msg, verdict) {
                router.push_reaction(MascotReactionMode::AllVisible, None, r);
                self.ready.notify_one();
            }
        }
    }
    fn push_speaker_reaction(&self, speaker: MascotId, reaction: MascotReaction) {
        self.pending.lock().unwrap().push_reaction(
            MascotReactionMode::SpeakerOnly,
            Some(speaker),
            reaction,
        );
        self.ready.notify_one();
    }
    fn register_audio(
        &self,
        id: Uuid,
        speaker: MascotId,
        amplitudes: Vec<u8>,
        reaction: Option<MascotReaction>,
    ) -> bool {
        self.pending
            .lock()
            .unwrap()
            .register_audio(id, speaker, amplitudes, reaction)
    }
    fn discard_audio(&self, id: Uuid) {
        self.pending.lock().unwrap().discard_audio(id);
        self.ready.notify_one();
    }
    fn cancel(&self) {
        self.pending.lock().unwrap().cancel();
        self.ready.notify_one();
    }
}

pub(crate) fn spawn(app: AppHandle, cancel: CancellationToken) {
    tauri::async_runtime::spawn(async move {
        let frames = app.state::<Arc<Frames>>();
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = frames.ready.notified() => {}
            }
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(FRAME_INTERVAL) => {}
            }
            let batch = frames.pending.lock().unwrap().take_frames(Instant::now());
            for (id, frame) in batch {
                if let Err(error) = app.emit_to(
                    EventTarget::webview_window(super::window_label(id)),
                    "mascot-frame",
                    frame,
                ) {
                    tracing::warn!(%error, "マスコットのフレーム通知に失敗");
                }
            }
        }
    });
}

#[tauri::command]
pub(crate) fn mascot_tts_playback(
    caller: WebviewWindow,
    frames: State<'_, Arc<Frames>>,
    playback: MascotPlayback,
) -> Result<(), String> {
    if caller.label() != "main" {
        return Err("再生状態の通知はメインウィンドウ専用です".into());
    }
    frames
        .pending
        .lock()
        .unwrap()
        .report_playback(playback, Instant::now())?;
    frames.ready.notify_one();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use reaction::MascotReaction::*;

    fn playback(id: u128, status: MascotPlaybackStatus) -> MascotPlayback {
        MascotPlayback {
            utterance_id: uuid::Uuid::from_u128(id).to_string(),
            status,
            amplitudes: vec![120, 255],
            position_ms: 20,
        }
    }

    #[test]
    fn frame_prioritizes_and_coalesces_reactions() {
        let mut pending = Pending::default();
        for reaction in [Nod, Nod, Thinking, Happy, Laugh, Surprised, Nod] {
            pending.reactions |= 1 << reaction as u8;
        }
        let now = Instant::now();
        assert_eq!(
            pending.take(now).unwrap().reactions,
            [Surprised, Happy, Laugh]
        );
        assert!(pending.take(now).is_none());
        pending.reactions |= 1 << Nod as u8;
        assert_eq!(pending.take(now).unwrap().reactions, [Nod]);
    }

    #[test]
    fn expression_toggle_preserves_audio_and_routes_reactions_to_nod() {
        use MascotPlaybackStatus::*;
        let mut router = MascotFrameRouter::default();
        let mut state = window::MascotSnapshot::from_config(MascotId::Metan, &Default::default());
        state.update(true, true, true, true, Some("model".into()), false);
        router.update_window(&state);
        let now = Instant::now();
        router.push_reaction(MascotReactionMode::AllVisible, None, Happy);
        assert!(router.register_audio(Uuid::from_u128(1), state.character, vec![200], Some(Laugh)));
        router.playback(playback(1, Waiting), now).unwrap();
        state.update(true, true, true, false, Some("model".into()), false);
        router.update_window(&state);
        assert_eq!(router.take_frames(now)[0].1.reactions, [Nod]);
        for reaction in [Surprised, Happy, Laugh, Thinking, Nod] {
            router.push_reaction(MascotReactionMode::AllVisible, None, reaction);
            assert_eq!(router.take_frames(now)[0].1.reactions, [Nod]);
        }
        router.playback(playback(1, Playing), now).unwrap();
        let (_, frame) = router.take_frames(now).pop().unwrap();
        assert_eq!(frame.reactions, [Nod]);
        assert_eq!(frame.lip_sync.unwrap().unwrap().amplitudes, [200]);
        state.update(true, true, true, true, Some("model".into()), false);
        router.update_window(&state);
        router.push_reaction(MascotReactionMode::AllVisible, None, Thinking);
        assert_eq!(router.take_frames(now)[0].1.reactions, [Thinking]);
    }

    #[test]
    fn frames_capture_expression_epoch_across_expression_toggles() {
        let mut router = MascotFrameRouter::default();
        let mut cfg = crate::config::AppConfig::default();
        cfg.mascot.expressions_enabled = true;
        let mut state = window::MascotSnapshot::from_config(MascotId::Metan, &cfg);
        let now = Instant::now();
        let [before_off, off, after_on] = [true, false, true].map(|expressions_enabled| {
            state.update(
                true,
                true,
                true,
                expressions_enabled,
                Some("model".into()),
                false,
            );
            router.update_window(&state);
            router.push_reaction(MascotReactionMode::AllVisible, None, Happy);
            router.take_frames(now).pop().unwrap().1
        });
        assert_eq!(before_off.reactions, [Happy]);
        assert_eq!(off.reactions, [Nod]);
        assert_eq!(after_on.reactions, [Happy]);
        assert_eq!(before_off.expression_epoch, 0);
        assert_eq!(off.expression_epoch, 1);
        assert_eq!(after_on.expression_epoch, 2);
        assert_eq!(before_off.generation, off.generation);
        assert_eq!(off.generation, after_on.generation);
        assert_eq!(
            serde_json::to_value(after_on).unwrap()["expressionEpoch"],
            2
        );
    }

    #[test]
    fn playback_coalesces_and_ignores_old_terminal_events() {
        use MascotPlaybackStatus::*;
        let mut pending = MascotFrameRouter::default();
        let mut state =
            window::MascotSnapshot::from_config(MascotId::Zundamon, &Default::default());
        state.update(true, true, true, true, Some("model".into()), false);
        pending.update_window(&state);
        for id in [1, 2] {
            assert!(pending.register_audio(
                Uuid::from_u128(id),
                state.character,
                vec![120, 255],
                None
            ));
        }
        let now = Instant::now();
        for (id, status) in [
            (1, Waiting),
            (1, Playing),
            (1, Ended),
            (2, Waiting),
            (2, Playing),
            (1, Ended),
        ] {
            pending.playback(playback(id, status), now).unwrap();
        }
        let (speaker, frame) = pending
            .take_frames(now + Duration::from_millis(10))
            .pop()
            .unwrap();
        assert_eq!(speaker, state.character);
        let lip = frame.lip_sync.unwrap().unwrap();
        assert_eq!(lip.utterance_id, Uuid::from_u128(2).to_string());
        assert_eq!(lip.position_ms, 30);
        for (status, open) in [(Waiting, false), (Playing, true), (Canceled, false)] {
            pending.playback(playback(2, status), now).unwrap();
            assert_eq!(
                pending.take_frames(now)[0]
                    .1
                    .lip_sync
                    .as_ref()
                    .unwrap()
                    .is_some(),
                open
            );
        }
    }

    #[test]
    fn visibility_generation_discards_pending_and_buffered_playback() {
        use MascotPlaybackStatus::*;
        let mut router = MascotFrameRouter::default();
        let mut state = window::MascotSnapshot::from_config(MascotId::Metan, &Default::default());
        let now = Instant::now();
        for visible in [true, false, true] {
            state.update(true, visible, true, true, Some("model".into()), false);
            router.update_window(&state);
            if state.generation == 1 {
                assert!(router.register_audio(
                    Uuid::from_u128(1),
                    state.character,
                    vec![200],
                    None
                ));
            }
            for status in [Waiting, Playing] {
                router.playback(playback(1, status), now).unwrap();
            }
        }
        assert!(router.take_frames(now).is_empty());
        assert!(router.register_audio(Uuid::from_u128(2), state.character, vec![200], None));
        for status in [Waiting, Playing] {
            router.playback(playback(2, status), now).unwrap();
        }
        assert_eq!(router.take_frames(now)[0].1.generation, state.generation);
    }
}
