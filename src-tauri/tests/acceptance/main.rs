//! 受け入れテストの束ね役。各機能の受け入れテストは `mod <name>;` でここに足す。
//! 受け入れテストは基準作成側(test-engineer)が書き、実装者は編集しない。

mod common;

// PR1: ローカル API の土台と認証(設計書 §5.3)
mod api_gate;
mod integrations_store;
mod obs_boundary;

// PR2: コメント取得と SSE(設計書 §5.4)
mod api_events;
mod api_feed;

// PR3: アプリ内操作(設計書 §5.5)
mod api_ops;
// PR4: Webhook の中核と保存(設計書 §5.6)
mod webhook_common;
mod webhook_delivery;
mod webhook_payload;
mod webhook_rules;
mod webhook_store;
mod webhook_url;

// PR1(ツイキャス): OAuth と保存(設計書 twitcasting §5.2)
mod twitcasting_auth;
mod twitcasting_config_mode;

// PR3'(ツイキャス): 公式 API ポーリングと mode 切替(.omc/plans/pr3-acceptance.md)
mod twitcasting_common;
mod twitcasting_api;
mod twitcasting_budget;
mod twitcasting_common_official;
mod twitcasting_cursor;
mod twitcasting_official_map;
mod twitcasting_official_source;
mod twitcasting_mode;
mod twitcasting_identifier_secrecy;

// 枠ごとの設定上書き (OV-001)
mod channel_overrides_common;
mod channel_overrides_config;
mod channel_overrides_commit;
mod channel_overrides_relay;
mod channel_overrides_tts;

mod achievements_common;
mod achievements_model;
mod achievements_currency;
mod achievements_store;
mod achievements_engine;
mod achievements_wiring;
// PR4(実績): Webhook と SSE への配信(.omc/plans/achievements-acceptance.md §3.7)
mod achievements_relay;
// ユーザー別ギフト金額(.omc/plans/listener-donation.md)
mod listener_donation;

// PR2(アンケート): Twitch 公式 Polls(.omc/plans/poll-pr2-twitch.md)
mod poll_twitch_common;
mod poll_twitch_scopes;
mod poll_twitch_helix;
mod poll_twitch_validate;
mod poll_twitch_poll;

// 自動バックアップ(.omc/plans/auto-backup.md)
mod backup;
// PR3(アンケート): YouTube 公式投票(.omc/plans/poll-pr3-youtube.md)
mod poll_youtube_common;
mod poll_youtube_http;
mod poll_youtube_validate;
mod poll_youtube_poll;

// 起動時に開くアプリと URL(.omc/plans/startup-launch.md)
mod startup_launch;

mod multi_mascot;
mod assistant_seika;
mod yukari_mascot;

#[test]
fn acceptance_harness_runs() {}
mod live_settings;
mod multi_backend_tts;
