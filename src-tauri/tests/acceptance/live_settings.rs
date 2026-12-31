use super::common::msg;
use fast_comment_lib::{
    api::TimerAction,
    config::{commit_config, AppConfig, TtsBackendKind},
    config_preview::{prepare, Barrier, PreviewState},
    format_tts_test,
    keyword_effects::KeywordEffects,
    moderation::{Moderator, Verdict},
    stats::{next_timer_snapshot, TimerSnapshot},
};
use serde_json::json;
use std::{
    fs,
    net::TcpListener,
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

#[test]
fn a01_a03_only_commit_changes_the_file_revision_and_watch() {
    let dir = tempfile::tempdir().unwrap();
    let mut saved = AppConfig::default();
    saved.save(dir.path()).unwrap();
    let path = dir.path().join("config.json");
    let bytes = fs::read(&path).unwrap();
    let rev = AtomicU64::new(0);
    let (tx, rx) = tokio::sync::watch::channel(saved.clone());
    let mut p = PreviewState::default();
    let patch = json!({"goals":{"comments":777},"tts":{"options":{"queue":{"maxPending":800}}}});
    let (next, normalized) = prepare(&saved, patch.clone()).unwrap();
    assert_eq!(next.tts.options.queue.max_pending, 500);
    p.install(Barrier { epoch: 0, seq: 1 }, patch, normalized, "preview")
        .unwrap();
    assert_eq!(p.effective(&saved), next);
    for (target, base) in [(dir.path(), 1), (path.as_path(), 0)] {
        assert!(commit_config(target, &rev, &tx, &mut saved, next.clone(), Some(base)).is_err());
        assert_eq!(p.effective(&saved), next);
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
    p.install(Barrier { epoch: 0, seq: 2 }, json!({}), json!({}), "clear")
        .unwrap();
    assert_eq!(p.effective(&saved), saved);
    assert!(!rx.has_changed().unwrap());
    assert_eq!(rev.load(Ordering::SeqCst), 0);
    assert_eq!(
        commit_config(dir.path(), &rev, &tx, &mut saved, next.clone(), Some(0)).unwrap(),
        1
    );
    assert_eq!(AppConfig::load(dir.path()).unwrap(), next);
}

#[test]
fn a05_runtime_rules_and_timer_revert_without_replaying_history() {
    let saved = AppConfig::default();
    let (live, _) = prepare(
        &saved,
        json!({
            "moderation":{"ngWords":["spam"],"highlights":["wow"]},
            "effects":{"enabled":true,"rules":[{"keyword":"hello","emoji":"!"}]},
            "timer":{"mode":"elapsed","defaultDurationSec":42},
            "participation":{"enabled":true,"keyword":"hello"},
            "tts":{"backend":"voicevox","options":{"dictionary":[{"from":"テスト","to":"確認"}]}}
        }),
    )
    .unwrap();
    let mut moderator = Moderator::new(&saved.moderation);
    moderator.hide_id("hidden");
    moderator.update_config(&live.moderation);
    assert_eq!(moderator.judge(&msg("spam")), Verdict::Hide);
    assert_eq!(moderator.judge(&msg("wow")), Verdict::Highlight);
    let mut effects = KeywordEffects::default();
    assert_eq!(
        effects
            .evaluate(&live.effects, &msg("wow"), Instant::now())
            .len(),
        1
    );
    assert!(msg("wow")
        .plain_text()
        .contains(&live.participation.keyword));
    assert_eq!(live.tts.backend, TtsBackendKind::Voicevox);
    assert!(format_tts_test(&live.tts.options).contains("確認"));
    let running = next_timer_snapshot(
        &TimerSnapshot::default(),
        TimerAction::Start,
        None,
        live.timer.default_duration_sec,
        &live.timer.mode,
        123,
    );
    moderator.update_config(&saved.moderation);
    assert_eq!(moderator.judge(&msg("hidden")), Verdict::Hide);
    assert_eq!(moderator.judge(&msg("spam")), Verdict::Show);
    assert!(effects
        .evaluate(&saved.effects, &msg("wow"), Instant::now())
        .is_empty());
    assert_eq!((running.running_since_ms, running.duration_sec), (123, 42));
}

#[test]
fn a06_preview_never_rebinds_an_obs_listener() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut saved = AppConfig::default();
    saved.obs.port = listener.local_addr().unwrap().port();
    let (cfg, _) = prepare(
        &saved,
        json!({"obs":{"ttlMs":0},"tts":{"backend":"bouyomi"}}),
    )
    .unwrap();
    assert_eq!(cfg.obs.port, saved.obs.port);
    assert_eq!(cfg.obs.ttl_ms, 500);
    assert!(prepare(&saved, json!({"obs":{"port":11180}})).is_err());
    assert!(TcpListener::bind(listener.local_addr().unwrap()).is_err());
}

#[test]
fn a04_partial_commit_preserves_other_drafts_and_never_persists_them() {
    let dir = tempfile::tempdir().unwrap();
    let mut saved = AppConfig::default();
    let old = saved.clone();
    let rev = AtomicU64::new(0);
    let (tx, _) = tokio::sync::watch::channel(saved.clone());
    let mut p = PreviewState::default();
    let patch = json!({"goals":{"comments":12345},"ui":{"notifyVolume":0.17},"moderation":{"ngWords":["draft"],"highlights":["star"]}});
    let (_, normalized) = prepare(&saved, patch.clone()).unwrap();
    p.install(Barrier { epoch: 0, seq: 1 }, patch, normalized, "preview")
        .unwrap();
    let mut next = old.clone();
    next.goals.show_in_app = true;
    next.moderation.ng_words.push("external".into());
    let revision = commit_config(dir.path(), &rev, &tx, &mut saved, next, None).unwrap();
    p.rebase(&old, &saved, revision, "partial");
    let runtime = p.effective(&saved);
    assert_eq!(runtime.moderation.ng_words, ["external"]);
    assert_eq!(runtime.moderation.highlights, ["star"]);
    assert_eq!(runtime.goals.comments, 12345);
    assert!(runtime.goals.show_in_app);
    let disk = AppConfig::load(dir.path()).unwrap();
    assert_eq!(disk.ui, old.ui);
    assert_eq!(disk.goals.comments, old.goals.comments);
    assert_eq!(disk.moderation.highlights, old.moderation.highlights);
    assert_eq!(disk, saved);
}
