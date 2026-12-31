//! YouTube チャンネル指定(@handle / channelId)から現在ライブ中の videoId を解決する。
//!
//! watch ページ抽出と同じく、固い deserialize は避け `serde_json::Value` と
//! 文字列マーカー/パス探索で欠落に強くする。

use std::collections::HashMap;
use std::time::Duration;

use reqwest::Client;
use serde_json::Value;
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

use crate::config::{ChannelConfig, ChannelPlatform, YoutubeOverrides};
use crate::model::{
    ChatMessage, LiveEvent, LiveStream, ModerationEvent, Platform, StreamOrientation,
    YoutubeReaction,
};
use crate::sources::SourceManager;
use crate::stats::{ViewerCountKind, YoutubeMetadataUpdate};

use super::parser::{find_value_by_key, parse_u64_value};
use super::{extract_video_id, is_video_id};

const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36";
const POLL_INTERVAL: Duration = Duration::from_secs(20);
const MAX_CHILDREN: usize = 4;
const LIVE_RESOLVE_MISS_LIMIT: u8 = 3;

const KEY_PLAYER_RESPONSE_MARKERS: &str = "liveResolvePlayerResponseMarkers";
const KEY_INITIAL_DATA_MARKERS: &str = "liveResolveInitialDataMarkers";
const KEY_VIDEO_ID_PATHS: &str = "liveResolveVideoIdPaths";
const KEY_VIDEO_ID_MARKER: &str = "liveResolveVideoIdMarker";
const KEY_START_TIME_PATHS: &str = "liveResolveStartTimestampPaths";

const DEFAULT_PLAYER_RESPONSE_MARKERS: &[&str] = &[
    "var ytInitialPlayerResponse =",
    "ytInitialPlayerResponse =",
    "\"ytInitialPlayerResponse\":",
];
const DEFAULT_INITIAL_DATA_MARKERS: &[&str] = &[
    "var ytInitialData =",
    "ytInitialData =",
    "\"ytInitialData\":",
];
const DEFAULT_VIDEO_ID_PATHS: &[&str] = &["videoDetails>videoId"];
const DEFAULT_VIDEO_ID_MARKER: &str = "\"videoId\":\"";
/// 配信開始時刻(ISO 8601)のパス。実ページ未確認の推測。
/// `youtubeOverrides.paths` の `liveResolveStartTimestampPaths`(改行区切り)で上書きできる。
const DEFAULT_START_TIME_PATHS: &[&str] =
    &["microformat>playerMicroformatRenderer>liveBroadcastDetails>startTimestamp"];

/// 現在ライブ中の動画 1 件分の情報(X 自動告知用)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveVideoInfo {
    pub video_id: String,
    pub orientation: StreamOrientation,
    pub title: Option<String>,
    /// 配信開始時刻(epoch ms)。取れなければ None。
    pub started_at_ms: Option<u64>,
    /// 対象 videoId とライブ確定シグナルが同じ動画オブジェクトに属すると確認できた時だけ true。
    /// 告知(Started)はこれが true の時だけ送る。チャット接続の判定には使わない。
    pub confirmed_live: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelIdentifier {
    Handle(String),
    ChannelId(String),
}

impl ChannelIdentifier {
    fn live_url(&self) -> String {
        self.tab_url("live")
    }

    fn streams_url(&self) -> String {
        self.tab_url("streams")
    }

    fn tab_url(&self, tab: &str) -> String {
        match self {
            ChannelIdentifier::Handle(handle) => {
                format!("https://www.youtube.com/@{}/{tab}", trim_handle_at(handle))
            }
            ChannelIdentifier::ChannelId(channel_id) => {
                format!("https://www.youtube.com/channel/{channel_id}/{tab}")
            }
        }
    }
}

/// `ChannelConfig.identifier` をチャンネル指定として解釈できる場合だけ返す。
pub fn parse_channel_identifier(input: &str) -> Option<ChannelIdentifier> {
    let s = input.trim();
    if s.is_empty() || is_video_id(s) {
        return None;
    }

    if let Some(handle) = s.strip_prefix('@').and_then(normalize_handle) {
        return Some(ChannelIdentifier::Handle(handle));
    }

    if is_channel_id(s) {
        return Some(ChannelIdentifier::ChannelId(s.to_string()));
    }

    let path = youtube_url_path(s)?;
    let mut segments = path
        .split('/')
        .map(str::trim)
        .filter(|segment| !segment.is_empty());
    let first = segments.next()?;

    if let Some(handle) = first.strip_prefix('@').and_then(normalize_handle) {
        return Some(ChannelIdentifier::Handle(handle));
    }
    if first.eq_ignore_ascii_case("channel") {
        let channel_id = segments.next()?;
        if is_channel_id(channel_id) {
            return Some(ChannelIdentifier::ChannelId(channel_id.to_string()));
        }
    }

    None
}

struct ActiveChild {
    cancel: CancellationToken,
    consecutive_misses: u8,
    started_emitted: bool,
    owner_verified: bool,
}

// Accepted video and its owner verification status, or a foreign video ID.
type CheckedVideo = Result<(LiveVideoInfo, bool), String>;

fn retire_missing(active: &mut HashMap<String, ActiveChild>, resolved: &[CheckedVideo]) {
    active.retain(|id, child| {
        let result = resolved.iter().find(|result| match result {
            Ok((info, _)) => &info.video_id == id,
            Err(foreign) => foreign == id,
        });
        match result {
            Some(Ok(_)) => child.consecutive_misses = 0,
            Some(Err(_)) => {
                child.cancel.cancel();
                return false;
            }
            None => {
                child.consecutive_misses += 1;
                if live_resolve_none_confirms_offline(true, child.consecutive_misses) {
                    child.cancel.cancel();
                    return false;
                }
            }
        }
        true
    });
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_live_resolve_poller(
    identifier: String,
    overrides: YoutubeOverrides,
    official_api_key: String,
    source_tx: broadcast::Sender<ChatMessage>,
    metadata_tx: mpsc::Sender<YoutubeMetadataUpdate>,
    reaction_tx: mpsc::Sender<Vec<YoutubeReaction>>,
    mod_tx: mpsc::Sender<ModerationEvent>,
    live_tx: Option<mpsc::Sender<LiveEvent>>,
    cancel: CancellationToken,
) {
    tauri::async_runtime::spawn(async move {
        let http = match Client::builder()
            .user_agent(USER_AGENT)
            .gzip(true)
            .timeout(Duration::from_secs(15))
            .build()
        {
            Ok(client) => client,
            Err(e) => {
                tracing::warn!("youtube:{identifier} live resolve HTTP client 初期化失敗: {e}");
                return;
            }
        };

        let manager = SourceManager::new(
            source_tx,
            overrides.clone(),
            official_api_key,
            // ここは YouTube 専用の spawn 経路なので X/niconico overrides は使われない。
            crate::config::XOverrides::default(),
            None,
            crate::config::NiconicoOverrides::default(),
            crate::sources::twitcasting::TwitcastingOverrides::default(),
            Some(metadata_tx.clone()),
            Some(reaction_tx),
            Some(mod_tx),
        );
        let Some(target) = parse_channel_identifier(&identifier) else {
            return;
        };
        let mut active_children = HashMap::<String, ActiveChild>::new();
        let mut live_state = None;
        loop {
            let resolved = tokio::select! {
                _ = cancel.cancelled() => break,
                res = resolve_channel(&http, &target, &overrides.paths, &active_children) => res,
            };
            match resolved {
                Ok(infos) => {
                    retire_missing(&mut active_children, &infos);
                    for (info, owner_verified) in infos.into_iter().flatten() {
                        let video_id = &info.video_id;
                        if active_children.len() >= MAX_CHILDREN
                            && !active_children.contains_key(video_id)
                        {
                            continue;
                        }
                        let child = active_children.entry(video_id.clone()).or_insert_with(|| {
                            let token = cancel.child_token();
                            manager.spawn_channel_with_cancel(
                                &ChannelConfig {
                                    platform: ChannelPlatform::Youtube,
                                    identifier: video_id.clone(),
                                    enabled: true,
                                    own_stream: false,
                                    overrides: Default::default(),
                                },
                                token.clone(),
                            );
                            super::metadata::spawn_metadata_poller(
                                video_id.clone(),
                                identifier.clone(),
                                overrides.clone(),
                                metadata_tx.clone(),
                                token.clone(),
                            );
                            tracing::info!(
                                "youtube:{identifier} live videoId 解決: {video_id} を接続"
                            );
                            ActiveChild {
                                cancel: token,
                                consecutive_misses: 0,
                                started_emitted: false,
                                owner_verified: false,
                            }
                        });
                        child.owner_verified |= owner_verified;
                        if info.confirmed_live && !child.started_emitted {
                            if let Some(tx) = &live_tx {
                                send_live_started(tx, &identifier, &info);
                            }
                            child.started_emitted = true;
                        }
                    }
                    let live = !active_children.is_empty();
                    if live_state != Some(live) {
                        if !send_live_status(&metadata_tx, &identifier, live, &cancel).await {
                            break;
                        }
                        live_state = Some(live);
                        if !live {
                            if let Some(tx) = &live_tx {
                                crate::sources::send_live_event(
                                    tx,
                                    LiveEvent::Ended {
                                        platform: Platform::Youtube,
                                        channel_identifier: identifier.clone(),
                                    },
                                );
                            }
                        }
                    }
                }
                Err(e) => {
                    for child in active_children.values_mut() {
                        child.consecutive_misses = 0;
                    }
                    tracing::debug!("youtube:{identifier} live resolve 取得失敗: {e:#}");
                }
            }
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(POLL_INTERVAL) => {}
            }
        }
        for child in active_children.into_values() {
            child.cancel.cancel();
        }
        tracing::info!("youtube:{identifier} live resolve poller 終了");
    });
}

fn send_live_started(tx: &mpsc::Sender<LiveEvent>, identifier: &str, info: &LiveVideoInfo) {
    crate::sources::send_live_event(
        tx,
        LiveEvent::Started(LiveStream {
            orientation: info.orientation,
            platform: Platform::Youtube,
            channel_identifier: identifier.to_string(),
            stream_id: info.video_id.clone(),
            title: info.title.clone(),
            url: format!("https://www.youtube.com/watch?v={}", info.video_id),
            started_at_ms: info.started_at_ms,
        }),
    );
}

fn live_resolve_none_confirms_offline(has_active_child: bool, consecutive_misses: u8) -> bool {
    !has_active_child || consecutive_misses >= LIVE_RESOLVE_MISS_LIMIT
}

async fn send_live_status(
    tx: &mpsc::Sender<YoutubeMetadataUpdate>,
    identifier: &str,
    live: bool,
    cancel: &CancellationToken,
) -> bool {
    let update = YoutubeMetadataUpdate {
        platform: Platform::Youtube,
        channel: identifier.to_string(),
        concurrent_viewers: None,
        viewers_kind: ViewerCountKind::Concurrent,
        likes: None,
        title: None,
        live: Some(live),
        notice: None,
        reactions_delta: None,
        full_snapshot: false,
    };
    tokio::select! {
        _ = cancel.cancelled() => false,
        sent = tx.send(update) => sent.is_ok(),
    }
}

pub async fn resolve_live_video_id(
    identifier: &str,
    overrides: &YoutubeOverrides,
) -> anyhow::Result<Option<String>> {
    let http = Client::builder()
        .user_agent(USER_AGENT)
        .gzip(true)
        .build()?;
    resolve_live_video_id_with_client(&http, identifier, overrides).await
}

pub async fn resolve_live_video_id_with_client(
    http: &Client,
    identifier: &str,
    overrides: &YoutubeOverrides,
) -> anyhow::Result<Option<String>> {
    Ok(resolve_live_info_with_client(http, identifier, overrides)
        .await?
        .map(|info| info.video_id))
}

pub async fn resolve_live_info_with_client(
    http: &Client,
    identifier: &str,
    overrides: &YoutubeOverrides,
) -> anyhow::Result<Option<LiveVideoInfo>> {
    let target = match parse_channel_identifier(identifier) {
        Some(target) => target,
        None => return Ok(None),
    };
    let html = fetch_page(http, target.live_url()).await?;
    Ok(extract_live_info_from_html(&html, &overrides.paths))
}

async fn fetch_page(http: &Client, url: String) -> reqwest::Result<String> {
    http.get(url)
        .header("Accept-Language", "ja,en;q=0.8")
        .send()
        .await?
        .error_for_status()?
        .text()
        .await
}

async fn resolve_channel(
    http: &Client,
    target: &ChannelIdentifier,
    paths: &HashMap<String, String>,
    active: &HashMap<String, ActiveChild>,
) -> anyhow::Result<Vec<CheckedVideo>> {
    let (live, streams) = tokio::join!(
        fetch_page(http, target.live_url()),
        fetch_page(http, target.streams_url()),
    );
    let target_id = match target {
        ChannelIdentifier::ChannelId(id) => Some(id.as_str()),
        ChannelIdentifier::Handle(_) => None,
    };
    let (infos, owner) = merge_pages(
        live.as_deref().ok(),
        streams.as_deref().ok(),
        paths,
        target_id,
    );
    if infos.is_empty() {
        // /live の取得エラーを未配信扱いにしない。
        live?;
    }
    // タブのバッジだけで告知せず、対象の watch ページで開始時刻と配信状態を確認。
    let owner = owner.as_deref();
    Ok(futures_util::future::join_all(infos.into_iter().map(|info| {
        let child = active.get(&info.video_id);
        check_candidate(info, child, paths, owner, async move |url| {
            fetch_page(http, url).await.ok()
        })
    }))
    .await)
}

async fn check_candidate(
    info: LiveVideoInfo,
    child: Option<&ActiveChild>,
    paths: &HashMap<String, String>,
    owner: Option<&str>,
    fetch_watch: impl AsyncFnOnce(String) -> Option<String>,
) -> CheckedVideo {
    let owner_verified = child.is_some_and(|child| child.owner_verified);
    let needs_owner_check = owner.is_some() && !owner_verified;
    if info.confirmed_live && (child.is_none() || !needs_owner_check) {
        return Ok((info, owner.is_some() || owner_verified));
    }
    if child.is_some_and(|child| child.started_emitted) && !needs_owner_check {
        return Ok((info, owner_verified));
    }

    let url = format!("https://www.youtube.com/watch?v={}", info.video_id);
    let Some(html) = fetch_watch(url).await else {
        return Ok((info, owner_verified));
    };
    let video_id = info.video_id.clone();
    confirm_watch(info, &html, paths, owner)
        .map(|info| (info, owner.is_some() || owner_verified))
        .ok_or(video_id)
}

fn merge_pages(
    live: Option<&str>,
    streams: Option<&str>,
    paths: &HashMap<String, String>,
    target_id: Option<&str>,
) -> (Vec<LiveVideoInfo>, Option<String>) {
    let initial_data = |html: &str| {
        split_lines(
            paths,
            KEY_INITIAL_DATA_MARKERS,
            DEFAULT_INITIAL_DATA_MARKERS,
        )
        .into_iter()
        .find_map(|marker| extract_json_value_after_marker(html, marker))
    };
    let root = streams.and_then(initial_data);
    let owner = target_id
        .map(str::to_owned)
        .or_else(|| streams.and_then(|html| page_owner(html, root.as_ref())))
        .or_else(|| {
            let html = live?;
            page_owner(html, initial_data(html).as_ref()).or_else(|| player_owner(html, paths))
        });
    let mut infos: Vec<_> = live
        .and_then(|html| {
            let info = extract_live_info_from_html(html, paths)?;
            (!player_owner_mismatch(html, paths, &info.video_id, owner.as_deref())).then_some(info)
        })
        .into_iter()
        .collect();
    if let Some(root) = &root {
        let tabs = [
            "/contents/twoColumnBrowseResultsRenderer/tabs",
            "/contents/singleColumnBrowseResultsRenderer/tabs",
            "/tabs",
        ]
        .into_iter()
        .find_map(|path| root.pointer(path)?.as_array());
        if let Some(tabs) = tabs {
            if let Some(content) = tabs.iter().find_map(|tab| {
                let tab = tab.get("tabRenderer")?;
                if tab.get("selected")?.as_bool()? {
                    tab.get("content")
                } else {
                    None
                }
            }) {
                collect_streams(content, owner.as_deref(), &mut infos);
            }
        } else {
            collect_streams(root, owner.as_deref(), &mut infos);
        }
    }
    (infos, owner)
}

fn page_owner(html: &str, root: Option<&Value>) -> Option<String> {
    [
        "/metadata/channelMetadataRenderer/externalId",
        "/metadata/channelMetadataRenderer/channelId",
        "/header/c4TabbedHeaderRenderer/channelId",
        "/channelId",
    ]
    .into_iter()
    .find_map(|path| root?.pointer(path)?.as_str().filter(|id| is_channel_id(id)))
    .map(str::to_owned)
    .or_else(|| meta_channel_id(html))
    .or_else(|| {
        [canonical_url(html), og_url(html)]
            .into_iter()
            .flatten()
            .find_map(|url| match parse_channel_identifier(&url)? {
                ChannelIdentifier::ChannelId(id) => Some(id),
                ChannelIdentifier::Handle(_) => None,
            })
    })
}

fn meta_channel_id(html: &str) -> Option<String> {
    ["itemprop=\"channelId\"", "itemprop='channelId'"]
        .into_iter()
        .find_map(|needle| extract_meta_content(html, needle).filter(|id| is_channel_id(id)))
}

fn player_owner(html: &str, paths: &HashMap<String, String>) -> Option<String> {
    split_lines(
        paths,
        KEY_PLAYER_RESPONSE_MARKERS,
        DEFAULT_PLAYER_RESPONSE_MARKERS,
    )
    .into_iter()
    .find_map(|marker| {
        let player = extract_json_value_after_marker(html, marker)?;
        let id = player.pointer("/videoDetails/channelId")?.as_str()?;
        is_channel_id(id).then(|| id.to_owned())
    })
}

fn player_owner_mismatch(
    html: &str,
    paths: &HashMap<String, String>,
    video_id: &str,
    owner: Option<&str>,
) -> bool {
    let Some(owner) = owner else {
        return false;
    };
    let id_paths = split_lines(paths, KEY_VIDEO_ID_PATHS, DEFAULT_VIDEO_ID_PATHS);
    split_lines(
        paths,
        KEY_PLAYER_RESPONSE_MARKERS,
        DEFAULT_PLAYER_RESPONSE_MARKERS,
    )
    .into_iter()
    .filter_map(|marker| extract_json_value_after_marker(html, marker))
    .any(|root| {
        id_paths
            .iter()
            .any(|path| dig_path(&root, path).and_then(Value::as_str) == Some(video_id))
            && root
                .pointer("/videoDetails/channelId")
                .and_then(Value::as_str)
                .is_some_and(|id| !id.is_empty() && id != owner)
    })
}

fn confirm_watch(
    mut info: LiveVideoInfo,
    html: &str,
    paths: &HashMap<String, String>,
    owner: Option<&str>,
) -> Option<LiveVideoInfo> {
    if player_owner_mismatch(html, paths, &info.video_id, owner)
        || owner.is_some_and(|owner| meta_channel_id(html).is_some_and(|id| id != owner))
    {
        return None;
    }
    if let Some(mut watch) =
        extract_live_info_from_html(html, paths).filter(|watch| watch.video_id == info.video_id)
    {
        if info.orientation == StreamOrientation::Vertical {
            watch.orientation = info.orientation;
        }
        info = watch;
    }
    Some(info)
}

// 動画単位で探索する。タブ全体のバッジを別の動画に結び付けない。
fn any_object(value: &Value, matches: fn(&serde_json::Map<String, Value>) -> bool) -> bool {
    match value {
        Value::Object(map) => matches(map) || map.values().any(|v| any_object(v, matches)),
        Value::Array(items) => items.iter().any(|v| any_object(v, matches)),
        _ => false,
    }
}

fn has_live_badge(value: &Value) -> bool {
    any_object(value, |map| {
        object_says_live(map)
            || matches!(
                map.get("style").and_then(Value::as_str),
                Some("BADGE_STYLE_TYPE_LIVE_NOW" | "LIVE")
            )
            || map.get("badgeStyle").and_then(Value::as_str)
                == Some("THUMBNAIL_OVERLAY_BADGE_STYLE_LIVE")
    })
}

fn has_shorts_hint(value: &Value) -> bool {
    any_object(value, |map| {
        map.get("reelWatchEndpoint").is_some_and(Value::is_object)
            || map
                .get("shortsLockupViewModel")
                .is_some_and(Value::is_object)
            || map.get("isShortsEligible").and_then(Value::as_bool) == Some(true)
            || map
                .get("url")
                .and_then(Value::as_str)
                .is_some_and(|url| url.contains("/shorts/"))
    })
}

fn renderer_owner_mismatch(item: &Value, owner: &str) -> bool {
    item.get("channelId")
        .and_then(Value::as_str)
        .is_some_and(|id| !id.is_empty() && id != owner)
        || ["ownerText", "shortBylineText", "longBylineText"]
            .into_iter()
            .filter_map(|key| item.get(key)?.get("runs")?.as_array())
            .flatten()
            .filter_map(|run| {
                run.pointer("/navigationEndpoint/browseEndpoint/browseId")?
                    .as_str()
            })
            .any(|id| is_channel_id(id) && id != owner)
}

fn collect_streams(value: &Value, owner: Option<&str>, infos: &mut Vec<LiveVideoInfo>) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_streams(item, owner, infos);
            }
        }
        Value::Object(map) => {
            for (key, item) in map {
                match key.as_str() {
                    "videoRenderer"
                    | "gridVideoRenderer"
                    | "lockupViewModel"
                    | "shortsLockupViewModel"
                    | "reelItemRenderer" => {}
                    "content"
                    | "contents"
                    | "items"
                    | "richGridRenderer"
                    | "richItemRenderer"
                    | "gridRenderer"
                    | "sectionListRenderer"
                    | "itemSectionRenderer" => {
                        collect_streams(item, owner, infos);
                        continue;
                    }
                    _ => continue,
                }
                if item.get("isUpcoming").and_then(Value::as_bool) == Some(true)
                    || owner.is_some_and(|owner| renderer_owner_mismatch(item, owner))
                    || !has_live_badge(item)
                {
                    continue;
                }
                let Some(id) = find_value_by_key(item, &["videoId", "contentId"])
                    .and_then(Value::as_str)
                    .filter(|id| is_video_id(id))
                else {
                    continue;
                };
                let vertical = matches!(key.as_str(), "shortsLockupViewModel" | "reelItemRenderer")
                    || has_shorts_hint(item);
                if let Some(info) = infos.iter_mut().find(|i| i.video_id == id) {
                    if vertical {
                        info.orientation = StreamOrientation::Vertical;
                    }
                } else if infos.len() < MAX_CHILDREN {
                    infos.push(LiveVideoInfo {
                        video_id: id.to_owned(),
                        orientation: if vertical {
                            StreamOrientation::Vertical
                        } else {
                            StreamOrientation::Unknown
                        },
                        title: None,
                        started_at_ms: None,
                        confirmed_live: false,
                    });
                }
            }
        }
        _ => {}
    }
}

fn player_orientation(root: &Value) -> StreamOrientation {
    use StreamOrientation::*;
    if root
        .pointer("/videoDetails/isShortsEligible")
        .and_then(Value::as_bool)
        == Some(true)
        || root
            .pointer("/microformat/playerMicroformatRenderer/canonicalUrl")
            .and_then(Value::as_str)
            .is_some_and(|url| url.contains("/shorts/"))
    {
        return Vertical;
    }
    let formats = ["formats", "adaptiveFormats"]
        .into_iter()
        .filter_map(|key| root.get("streamingData")?.get(key)?.as_array())
        .flatten();
    root.pointer("/microformat/playerMicroformatRenderer")
        .into_iter()
        .chain(formats)
        .find_map(|v| {
            let w = parse_u64_value(v.get("width")?)?;
            let h = parse_u64_value(v.get("height")?)?;
            if w == 0 || h == 0 || w == h {
                return None;
            }
            Some(if h > w { Vertical } else { Horizontal })
        })
        .unwrap_or(Unknown)
}

/// ライブ中の videoId に加え、同じ HTML からタイトルと開始時刻を取る。
/// `isLive` 等の確定シグナルが無ければ(待機枠を含め)None。
pub fn extract_live_info_from_html(
    html: &str,
    paths: &HashMap<String, String>,
) -> Option<LiveVideoInfo> {
    let video_id = extract_live_video_id_from_html(html, paths)?;
    let title = super::metadata::extract_title_from_html(html, paths);
    let started_at_ms = extract_start_time_ms(html, paths);
    let (confirmed_live, mut orientation) = confirm_live_same_video(html, paths, &video_id);
    // 関連動画の Shorts URL は使わず、対象動画自身の canonical / og:url だけを見る。
    if [canonical_url(html), og_url(html)]
        .into_iter()
        .flatten()
        .any(|url| url.contains("/shorts/") && extract_video_id(&url) == video_id)
    {
        orientation = StreamOrientation::Vertical;
    }
    Some(LiveVideoInfo {
        video_id,
        title,
        started_at_ms,
        confirmed_live,
        orientation,
    })
}

/// 告知用の厳密判定。同じ player response 内で、対象 videoId を持つ動画オブジェクトが
/// 自身で配信中(isLive / isLiveNow)を示し、かつ待機枠(isUpcoming)でない時だけ true。
/// microformat の liveBroadcastDetails.isLiveNow も、同じ player response が対象 videoId の
/// ものである場合に限り採用する。関連付けが不明(別動画の isLive・HTML 近傍文字列等)は false。
fn confirm_live_same_video(
    html: &str,
    paths: &HashMap<String, String>,
    video_id: &str,
) -> (bool, StreamOrientation) {
    let mut orientation = StreamOrientation::Unknown;
    let id_paths = split_lines(paths, KEY_VIDEO_ID_PATHS, DEFAULT_VIDEO_ID_PATHS);
    for marker in split_lines(
        paths,
        KEY_PLAYER_RESPONSE_MARKERS,
        DEFAULT_PLAYER_RESPONSE_MARKERS,
    ) {
        let Some(root) = extract_json_value_after_marker(html, marker) else {
            continue;
        };
        for path in &id_paths {
            if dig_path(&root, path).and_then(Value::as_str) != Some(video_id) {
                continue;
            }
            orientation = player_orientation(&root);
            let parent_path = path.rsplit_once('>').map_or("", |(parent, _)| parent);
            let Some(parent) = dig_path(&root, parent_path).and_then(Value::as_object) else {
                continue;
            };
            let upcoming = parent
                .get("isUpcoming")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if upcoming {
                continue;
            }
            let broadcast_live = root
                .get("microformat")
                .and_then(|v| v.get("playerMicroformatRenderer"))
                .and_then(|v| v.get("liveBroadcastDetails"))
                .and_then(Value::as_object)
                .is_some_and(object_says_live);
            if object_says_live(parent) || broadcast_live {
                return (true, orientation);
            }
        }
    }
    (false, orientation)
}

fn extract_start_time_ms(html: &str, paths: &HashMap<String, String>) -> Option<u64> {
    let start_paths = split_lines(paths, KEY_START_TIME_PATHS, DEFAULT_START_TIME_PATHS);
    for marker in split_lines(
        paths,
        KEY_PLAYER_RESPONSE_MARKERS,
        DEFAULT_PLAYER_RESPONSE_MARKERS,
    ) {
        let Some(root) = extract_json_value_after_marker(html, marker) else {
            continue;
        };
        for path in &start_paths {
            let ms = dig_path(&root, path)
                .and_then(Value::as_str)
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s.trim()).ok())
                .and_then(|t| u64::try_from(t.timestamp_millis()).ok());
            if ms.is_some() {
                return ms;
            }
        }
    }
    None
}

pub fn extract_live_video_id_from_html(
    html: &str,
    paths: &HashMap<String, String>,
) -> Option<String> {
    extract_from_json_roots(html, paths)
        .or_else(|| extract_marker_video_id(html, paths))
        .or_else(|| extract_canonical_video_id(html))
        .or_else(|| extract_og_url_video_id(html))
}

fn extract_from_json_roots(html: &str, paths: &HashMap<String, String>) -> Option<String> {
    let mut roots = Vec::new();
    for marker in split_lines(
        paths,
        KEY_PLAYER_RESPONSE_MARKERS,
        DEFAULT_PLAYER_RESPONSE_MARKERS,
    ) {
        if let Some(value) = extract_json_value_after_marker(html, marker) {
            roots.push(value);
        }
    }
    for marker in split_lines(
        paths,
        KEY_INITIAL_DATA_MARKERS,
        DEFAULT_INITIAL_DATA_MARKERS,
    ) {
        if let Some(value) = extract_json_value_after_marker(html, marker) {
            roots.push(value);
        }
    }

    extract_string_by_paths(
        &roots,
        &split_lines(paths, KEY_VIDEO_ID_PATHS, DEFAULT_VIDEO_ID_PATHS),
    )
    .or_else(|| roots.iter().find_map(find_live_video_id))
}

fn extract_canonical_video_id(html: &str) -> Option<String> {
    if !html_has_live_hint(html) {
        return None;
    }
    canonical_url(html).and_then(|url| valid_video_id_from_url(&url))
}

fn canonical_url(html: &str) -> Option<String> {
    extract_link_href(html, "rel=\"canonical\"")
        .or_else(|| extract_link_href(html, "rel='canonical'"))
}

fn extract_og_url_video_id(html: &str) -> Option<String> {
    if !html_has_live_hint(html) {
        return None;
    }
    og_url(html).and_then(|url| valid_video_id_from_url(&url))
}

fn og_url(html: &str) -> Option<String> {
    extract_meta_content(html, "property=\"og:url\"")
        .or_else(|| extract_meta_content(html, "property='og:url'"))
        .or_else(|| extract_meta_content(html, "name=\"og:url\""))
        .or_else(|| extract_meta_content(html, "name='og:url'"))
}

fn valid_video_id_from_url(url: &str) -> Option<String> {
    let video_id = extract_video_id(url);
    if is_video_id(&video_id) {
        Some(video_id)
    } else {
        None
    }
}

fn extract_string_by_paths(roots: &[Value], paths: &[&str]) -> Option<String> {
    for root in roots {
        if !value_has_live_hint(root) {
            continue;
        }
        for path in paths {
            if let Some(video_id) = dig_path(root, path)
                .and_then(|value| value.as_str())
                .filter(|s| is_video_id(s))
            {
                return Some(video_id.to_string());
            }
        }
    }
    None
}

fn dig_path<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = value;
    for raw in path.split('>').map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(index) = raw.parse::<usize>() {
            cur = cur.get(index)?;
        } else {
            cur = cur.get(raw)?;
        }
    }
    Some(cur)
}

fn find_live_video_id(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => {
            if object_says_live(map) {
                if let Some(video_id) = map.get("videoId").and_then(|v| v.as_str()) {
                    if is_video_id(video_id) {
                        return Some(video_id.to_string());
                    }
                }
                if let Some(video_id) = map
                    .get("watchEndpoint")
                    .and_then(|v| v.get("videoId"))
                    .and_then(|v| v.as_str())
                {
                    if is_video_id(video_id) {
                        return Some(video_id.to_string());
                    }
                }
            }
            map.values().find_map(find_live_video_id)
        }
        Value::Array(values) => values.iter().find_map(find_live_video_id),
        _ => None,
    }
}

fn object_says_live(map: &serde_json::Map<String, Value>) -> bool {
    map.iter().any(|(key, value)| {
        // 「現在配信中」の確定シグナルのみを採用する。
        // `isLiveContent` は“ライブ配信タイプの動画”を表し配信終了後も true のため除外
        // (終了済み/アーカイブへの誤接続を防ぐ)。live-now を表す `isLive` / `isLiveNow` のみ。
        (key.eq_ignore_ascii_case("isLive") || key.eq_ignore_ascii_case("isLiveNow"))
            && value.as_bool().unwrap_or(false)
    })
}

fn value_has_live_hint(value: &Value) -> bool {
    match value {
        Value::Object(map) => object_says_live(map) || map.values().any(value_has_live_hint),
        Value::Array(values) => values.iter().any(value_has_live_hint),
        _ => false,
    }
}

fn extract_marker_video_id(html: &str, paths: &HashMap<String, String>) -> Option<String> {
    let marker = path_or(paths, KEY_VIDEO_ID_MARKER, DEFAULT_VIDEO_ID_MARKER);
    let mut offset = 0usize;
    while let Some(relative) = html[offset..].find(marker) {
        let start = offset + relative + marker.len();
        let tail = &html[start..];
        let end = tail.find('"')?;
        let video_id = &tail[..end];
        if is_video_id(video_id) && nearby_live_hint(html, start) {
            return Some(video_id.to_string());
        }
        offset = start + end;
    }
    None
}

fn nearby_live_hint(html: &str, center: usize) -> bool {
    let start = previous_char_boundary(html, center.saturating_sub(512));
    let end = next_char_boundary(html, (center + 512).min(html.len()));
    html_has_live_hint(&html[start..end])
}

fn html_has_live_hint(html: &str) -> bool {
    // 「現在配信中」を表すフラグのみ。`isLiveContent`(配信タイプ=終了後も true) や
    // `liveBroadcastDetails`(終了配信にも存在) は live-now の証拠にならないので採用しない。
    [
        "\"isLive\":true",
        "\"isLiveNow\":true",
        "\"isNowLive\":true",
        "\\\"isLive\\\":true",
        "\\\"isLiveNow\\\":true",
        "\\\"isNowLive\\\":true",
        "&quot;isLive&quot;:true",
        "&quot;isLiveNow&quot;:true",
        "&quot;isNowLive&quot;:true",
    ]
    .iter()
    .any(|needle| contains_ascii_case_insensitive_ignoring_ws(html, needle))
}

fn previous_char_boundary(text: &str, mut idx: usize) -> usize {
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn next_char_boundary(text: &str, mut idx: usize) -> usize {
    while idx < text.len() && !text.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

fn extract_json_value_after_marker(html: &str, marker: &str) -> Option<Value> {
    let marker_pos = html.find(marker)? + marker.len();
    let tail = &html[marker_pos..];
    let brace_pos = tail.find('{')?;
    let json_start = marker_pos + brace_pos;
    let json = balanced_json_object(&html[json_start..])?;
    serde_json::from_str(json).ok()
}

fn balanced_json_object(text: &str) -> Option<&str> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;

    for (idx, ch) in text.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
                continue;
            }
            match ch {
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }

        match ch {
            '"' => in_string = true,
            '{' => depth = depth.saturating_add(1),
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(&text[..idx + ch.len_utf8()]);
                }
            }
            _ => {}
        }
    }

    None
}

fn extract_link_href(html: &str, needle: &str) -> Option<String> {
    let tag_start = html.find(needle)?;
    let tag_prefix = html[..tag_start].rfind('<')?;
    let tag_tail = &html[tag_prefix..];
    let tag_end = tag_tail.find('>')?;
    let tag = &tag_tail[..tag_end];
    extract_attr_value(tag, "href")
}

fn extract_meta_content(html: &str, needle: &str) -> Option<String> {
    let tag_start = html.find(needle)?;
    let tag_prefix = html[..tag_start].rfind('<')?;
    let tag_tail = &html[tag_prefix..];
    let tag_end = tag_tail.find('>')?;
    let tag = &tag_tail[..tag_end];
    extract_attr_value(tag, "content")
}

fn extract_attr_value(tag: &str, attr: &str) -> Option<String> {
    let attr_pos = find_ascii_case_insensitive(tag, attr)?;
    let after_attr = &tag[attr_pos + attr.len()..];
    let equals_pos = after_attr.find('=')?;
    let mut value = after_attr[equals_pos + 1..].trim_start();
    let quote = value.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    value = &value[quote.len_utf8()..];
    let end = value.find(quote)?;
    Some(decode_html_entities(&value[..end]))
}

fn decode_html_entities(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

fn contains_ascii_case_insensitive_ignoring_ws(haystack: &str, needle: &str) -> bool {
    let needle = needle.as_bytes();
    if needle.is_empty() {
        return true;
    }
    let mut matched = 0usize;
    for &byte in haystack.as_bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if byte.eq_ignore_ascii_case(&needle[matched]) {
            matched += 1;
            if matched == needle.len() {
                return true;
            }
        } else {
            matched = usize::from(byte.eq_ignore_ascii_case(&needle[0]));
        }
    }
    false
}

fn path_or<'a>(paths: &'a HashMap<String, String>, key: &str, default: &'a str) -> &'a str {
    paths
        .get(key)
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(default)
}

fn split_lines<'a>(
    paths: &'a HashMap<String, String>,
    key: &str,
    default: &'static [&'static str],
) -> Vec<&'a str> {
    match paths.get(key).map(String::as_str).filter(|s| !s.is_empty()) {
        Some(s) => s
            .split('\n')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .collect(),
        None => default.to_vec(),
    }
}

fn youtube_url_path(input: &str) -> Option<&str> {
    let marker = "youtube.com/";
    let idx = find_ascii_case_insensitive(input, marker)?;
    let tail = &input[idx + marker.len()..];
    let path = tail
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim_matches('/');
    if path.is_empty() {
        None
    } else {
        Some(path)
    }
}

fn normalize_handle(value: &str) -> Option<String> {
    let handle = value
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .trim()
        .trim_start_matches('@');
    if handle.is_empty() {
        None
    } else {
        Some(handle.to_string())
    }
}

fn trim_handle_at(value: &str) -> &str {
    value.trim().trim_start_matches('@')
}

fn is_channel_id(value: &str) -> bool {
    let s = value.trim();
    s.len() == 24
        && s.starts_with("UC")
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_paths() -> HashMap<String, String> {
        HashMap::new()
    }

    #[test]
    fn parses_channel_identifiers() {
        assert_eq!(
            parse_channel_identifier("@example"),
            Some(ChannelIdentifier::Handle("example".to_string()))
        );
        assert_eq!(
            parse_channel_identifier("youtube.com/@example/live"),
            Some(ChannelIdentifier::Handle("example".to_string()))
        );
        assert_eq!(
            parse_channel_identifier(
                "https://www.youtube.com/channel/UC1234567890123456789012/live"
            ),
            Some(ChannelIdentifier::ChannelId(
                "UC1234567890123456789012".to_string()
            ))
        );
        assert_eq!(parse_channel_identifier("dQw4w9WgXcQ"), None);
        assert_eq!(
            parse_channel_identifier("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            None
        );
    }

    const LIVE_PAGE: &str = r#"<html><head><title>テスト配信 - YouTube</title></head><body><script>
        var ytInitialPlayerResponse = {
            "videoDetails": {"videoId": "dQw4w9WgXcQ", "title": "夜のゲーム配信", "isLive": true},
            "microformat": {"playerMicroformatRenderer": {"liveBroadcastDetails": {
                "isLiveNow": true, "startTimestamp": "2026-11-14T10:00:00+09:00"}}}
        };
    </script></body></html>"#;

    #[test]
    fn streams_merge_deduplicates_and_live_works_alone() {
        assert_eq!(
            parse_channel_identifier("@abc").unwrap().streams_url(),
            "https://www.youtube.com/@abc/streams"
        );
        assert_eq!(
            parse_channel_identifier("UC1234567890123456789012")
                .unwrap()
                .streams_url(),
            "https://www.youtube.com/channel/UC1234567890123456789012/streams"
        );
        let live = LIVE_PAGE.replace(
            "\"liveBroadcastDetails\"",
            "\"width\":1920,\"height\":1080,\"liveBroadcastDetails\"",
        );
        let streams = r#"var ytInitialData = {"contents":[
            {"videoRenderer":{"videoId":"dQw4w9WgXcQ","badges":[{"metadataBadgeRenderer":{"style":"BADGE_STYLE_TYPE_LIVE_NOW"}}]}},
            {"shortsLockupViewModel":{"onTap":{"innertubeCommand":{"reelWatchEndpoint":{"videoId":"vvvvvvvvvvv"}}},"thumbnailOverlays":[{"thumbnailOverlayTimeStatusRenderer":{"style":"LIVE"}}]}},
            {"gridVideoRenderer":{"videoId":"aaaaaaaaaaa","isLiveContent":true}},
            {"reelItemRenderer":{"videoId":"bbbbbbbbbbb","isUpcoming":true,"isLive":true}}
        ]};"#;
        let (tab, _) = merge_pages(None, Some(streams), &empty_paths(), None);
        assert_eq!(tab.len(), 2);
        assert_eq!(tab[0].orientation, StreamOrientation::Unknown);
        assert_eq!(tab[1].video_id, "vvvvvvvvvvv");
        assert_eq!(tab[1].orientation, StreamOrientation::Vertical);
        let (both, _) = merge_pages(Some(&live), Some(streams), &empty_paths(), None);
        assert_eq!(both.len(), 2);
        assert_eq!(both[0].orientation, StreamOrientation::Horizontal);
        assert!(both[0].confirmed_live);
        assert!(!both[1].confirmed_live);
        assert_eq!(
            merge_pages(Some(&live), None, &empty_paths(), None).0,
            both[..1]
        );
    }

    #[test]
    fn streams_exclude_related_videos_and_mismatched_owners() {
        let streams = r#"var ytInitialData = {
            "metadata":{"channelMetadataRenderer":{"externalId":"UC1234567890123456789012"}},
            "sidebar":{"compactVideoRenderer":{"videoId":"ccccccccccc","isLive":true}},
            "contents":{"twoColumnBrowseResultsRenderer":{"tabs":[
                {"tabRenderer":{"selected":false,"content":{"videoRenderer":{"videoId":"aaaaaaaaaaa","isLive":true}}}},
                {"tabRenderer":{"selected":true,"content":{"richGridRenderer":{"contents":[
                    {"richItemRenderer":{"content":{"videoRenderer":{"videoId":"bbbbbbbbbbb","channelId":"UC0000000000000000000000","isLive":true}}}},
                    {"compactVideoRenderer":{"videoId":"ccccccccccc","isLive":true}},
                    {"related":{"videoRenderer":{"videoId":"ddddddddddd","isLive":true}}},
                    {"richItemRenderer":{"content":{"videoRenderer":{"videoId":"abcdefghijk","isLive":true}}}}
                ]}}}}
            ]}}
        };"#;
        let paths = empty_paths();
        let (candidates, owner) = merge_pages(None, Some(streams), &paths, None);
        let owner_id = "UC1234567890123456789012";
        assert_eq!(owner.as_deref(), Some(owner_id));
        let streams_without_owner = streams.replace(owner_id, "");
        let explicit = merge_pages(None, Some(&streams_without_owner), &paths, Some(owner_id));
        assert_eq!(explicit, (candidates.clone(), owner.clone()));
        assert_eq!(candidates.len(), 1);
        let candidate = candidates.into_iter().next().unwrap();
        assert_eq!(candidate.video_id, "abcdefghijk");
        assert!(!candidate.confirmed_live);

        for (channel, accepted) in [
            (r#","channelId":"UC0000000000000000000000""#, false),
            (r#","channelId":"UC1234567890123456789012""#, true),
            ("", true),
        ] {
            let watch = format!(
                r#"var ytInitialPlayerResponse = {{"videoDetails":{{"videoId":"abcdefghijk","isLive":true{channel}}}}};"#
            );
            let confirmed = confirm_watch(candidate.clone(), &watch, &paths, owner.as_deref());
            assert_eq!(
                confirmed.as_ref().map(|info| info.confirmed_live),
                accepted.then_some(true)
            );
        }
    }

    #[test]
    fn handle_uses_live_owner_when_streams_lacks_metadata() {
        let streams = r#"var ytInitialData = {"tabs":[{"tabRenderer":{"selected":true,
            "content":{"videoRenderer":{"videoId":"bbbbbbbbbbb","isLive":true,
                "channelId":"UC0000000000000000000000"}}
        }}]};"#;
        let watch = r#"var ytInitialPlayerResponse = {"videoDetails":{
            "videoId":"bbbbbbbbbbb","isLive":true,"channelId":"UC0000000000000000000000"
        }};"#;
        let paths = empty_paths();
        for live in [
            r#"var ytInitialPlayerResponse = {"videoDetails":{"channelId":"UC1234567890123456789012"}};"#,
            r#"var ytInitialData = {"metadata":{"channelMetadataRenderer":{"externalId":"UC1234567890123456789012"}}};"#,
        ] {
            let (infos, owner) = merge_pages(Some(live), Some(streams), &paths, None);
            assert!(infos.is_empty());
            assert_eq!(owner.as_deref(), Some("UC1234567890123456789012"));

            // renderer に ID がない場合も watch で別チャンネルの配信を除外する。
            let anonymous = streams.replace("UC0000000000000000000000", "");
            let (mut infos, owner) = merge_pages(Some(live), Some(&anonymous), &paths, None);
            let candidate = infos.pop().unwrap();
            assert_eq!(candidate.video_id, "bbbbbbbbbbb");
            assert!(confirm_watch(candidate, watch, &paths, owner.as_deref()).is_none());
        }
    }

    const OWNER_ID: &str = "UC1234567890123456789012";
    const ANONYMOUS_STREAMS: &str = r#"var ytInitialData = {"contents":
        {"videoRenderer":{"videoId":"bbbbbbbbbbb","isLive":true}}};"#;
    const OWNER_LIVE: &str = r#"var ytInitialPlayerResponse = {"videoDetails":
        {"channelId":"UC1234567890123456789012"}};"#;
    const WATCH_WITHOUT_PLAYER_OWNER: &str = r#"var ytInitialPlayerResponse = {
        "videoDetails":{"videoId":"bbbbbbbbbbb","isLive":true}};"#;

    #[test]
    fn watch_rejects_foreign_meta_channel_id_without_player_owner() {
        let paths = empty_paths();
        let (mut infos, owner) = merge_pages(Some(OWNER_LIVE), Some(ANONYMOUS_STREAMS), &paths, None);
        let info = infos.pop().unwrap();
        assert_eq!(owner.as_deref(), Some(OWNER_ID));
        for quote in ['"', '\''] {
            for (channel_id, accepted) in [
                ("UC0000000000000000000000", false),
                (OWNER_ID, true),
                ("invalid-channel-id", true),
            ] {
                let html = format!(
                    "<meta itemprop={quote}channelId{quote} content={quote}{channel_id}{quote}>{WATCH_WITHOUT_PLAYER_OWNER}"
                );
                let checked = confirm_watch(info.clone(), &html, &paths, owner.as_deref());
                assert_eq!(checked.map(|info| info.confirmed_live), accepted.then_some(true));
            }
        }
    }

    #[tokio::test]
    async fn started_child_rechecks_when_owner_becomes_known() {
        let paths = empty_paths();
        let (mut infos, owner) = merge_pages(None, Some(ANONYMOUS_STREAMS), &paths, None);
        assert!(owner.is_none());
        let (started, owner_verified) = check_candidate(
            infos.pop().unwrap(),
            None,
            &paths,
            owner.as_deref(),
            async |_| Some(WATCH_WITHOUT_PLAYER_OWNER.to_owned()),
        )
        .await
        .unwrap();
        assert!(started.confirmed_live);
        assert!(!owner_verified);
        let cancel = CancellationToken::new();
        let mut child = ActiveChild {
            cancel: cancel.clone(),
            consecutive_misses: 0,
            started_emitted: true,
            owner_verified,
        };
        let (mut infos, owner) = merge_pages(Some(OWNER_LIVE), Some(ANONYMOUS_STREAMS), &paths, None);
        let info = infos.pop().unwrap();
        let owner = owner.as_deref();
        assert_eq!(owner, Some(OWNER_ID));

        let foreign = check_candidate(info.clone(), Some(&child), &paths, owner, async |url| {
            assert_eq!(url, "https://www.youtube.com/watch?v=bbbbbbbbbbb");
            Some(format!(
                r#"<meta itemprop="channelId" content="UC0000000000000000000000">{WATCH_WITHOUT_PLAYER_OWNER}"#
            ))
        })
        .await;
        assert_eq!(foreign.as_ref().unwrap_err(), &info.video_id);

        let (_, verified) = check_candidate(info.clone(), Some(&child), &paths, owner, async |_| {
            Some(format!(
                r#"<meta itemprop="channelId" content="{OWNER_ID}">{WATCH_WITHOUT_PLAYER_OWNER}"#
            ))
        })
        .await
        .unwrap();
        assert!(verified);
        for (owner, verified) in [(None, false), (owner, verified)] {
            child.owner_verified = verified;
            let checked = check_candidate(info.clone(), Some(&child), &paths, owner, async |_| {
                panic!("started child should skip watch when owner is verified or unknown")
            })
            .await;
            assert_eq!(checked, Ok((info.clone(), verified)));
        }

        child.owner_verified = false;
        let mut active = HashMap::from([(info.video_id, child)]);
        retire_missing(&mut active, &[foreign]);
        assert!(active.is_empty());
        assert!(cancel.is_cancelled());
    }

    #[test]
    fn video_renderer_detects_shorts_url_after_avatar_url() {
        let streams = r#"var ytInitialData = {"items":[
            {"videoRenderer":{
                "videoId":"abcdefghijk","isLive":true,"avatar":{"url":"/avatar.jpg"},
                "navigationEndpoint":{"commandMetadata":{"webCommandMetadata":{"url":"/shorts/abcdefghijk"}}}
            }}
        ]};"#;
        let watch = r#"var ytInitialPlayerResponse = {"videoDetails":{"videoId":"abcdefghijk","isLive":true}};"#;
        let paths = empty_paths();
        let (mut candidates, owner) = merge_pages(None, Some(streams), &paths, None);
        let candidate = candidates.pop().unwrap();
        assert_eq!(candidate.orientation, StreamOrientation::Vertical);
        let confirmed = confirm_watch(candidate, watch, &paths, owner.as_deref()).unwrap();
        assert!(confirmed.confirmed_live);
        assert_eq!(confirmed.orientation, StreamOrientation::Vertical);
    }

    #[test]
    fn streams_cap_and_per_child_misses() {
        let mut infos = vec![];
        for i in 0..6 {
            collect_streams(
                &serde_json::json!({"gridVideoRenderer":{"videoId":format!("{i:011}"), "isLive":true}}),
                None,
                &mut infos,
            );
        }
        assert_eq!(infos.len(), MAX_CHILDREN);
        let mut children: HashMap<_, _> = infos
            .iter()
            .map(|i| {
                (
                    i.video_id.clone(),
                    ActiveChild {
                        cancel: CancellationToken::new(),
                        consecutive_misses: 0,
                        started_emitted: true,
                        owner_verified: false,
                    },
                )
            })
            .collect();
        let removed = children[&infos[0].video_id].cancel.clone();
        let infos: Vec<_> = infos.into_iter().map(|info| Ok((info, false))).collect();
        retire_missing(&mut children, &infos[1..]);
        retire_missing(&mut children, &infos);
        for _ in 1..LIVE_RESOLVE_MISS_LIMIT {
            retire_missing(&mut children, &infos[1..]);
        }
        assert!(!removed.is_cancelled());
        retire_missing(&mut children, &infos[1..]);
        assert!(removed.is_cancelled());
        assert_eq!(children.len(), MAX_CHILDREN - 1);
        assert!(children
            .values()
            .all(|c| c.started_emitted && !c.cancel.is_cancelled()));
    }

    #[test]
    fn player_dimensions_and_shorts_hints() {
        let html = format!(
            r#"<link rel="canonical" href="https://youtube.com/shorts/dQw4w9WgXcQ">{LIVE_PAGE}"#
        );
        assert_eq!(
            extract_live_info_from_html(&html, &empty_paths())
                .unwrap()
                .orientation,
            StreamOrientation::Vertical
        );
        let streams = r#"var ytInitialData = {"items":[
            {"lockupViewModel":{"contentId":"zzzzzzzzzzz","avatar":{"url":"/avatar"},"onTap":{"url":"/shorts/zzzzzzzzzzz"},"badgeStyle":"THUMBNAIL_OVERLAY_BADGE_STYLE_LIVE"}},
            {"reelItemRenderer":{"videoId":"aaaaaaaaaaa","isLiveNow":true}}
        ]};"#;
        let (tab, _) = merge_pages(None, Some(streams), &empty_paths(), None);
        assert_eq!(tab.len(), 2);
        assert!(tab
            .iter()
            .all(|info| info.orientation == StreamOrientation::Vertical));
        use serde_json::json;
        use StreamOrientation::*;
        assert_eq!(
            player_orientation(
                &json!({"streamingData":{"formats":[{},{"width":1080,"height":1920}]}})
            ),
            Vertical
        );
        assert_eq!(
            player_orientation(
                &json!({"streamingData":{"adaptiveFormats":[{"width":"640","height":360}]}})
            ),
            Horizontal
        );
        assert_eq!(
            player_orientation(&json!({"videoDetails":{"isShortsEligible":true}})),
            Vertical
        );
        assert_eq!(
            player_orientation(&json!({"streamingData":{"formats":[{"height":360}]}})),
            Unknown
        );
    }

    /// AC-3
    #[test]
    fn live_info_has_video_id_title_and_start_time() {
        let info = extract_live_info_from_html(LIVE_PAGE, &empty_paths()).expect("live");
        assert_eq!(info.video_id, "dQw4w9WgXcQ");
        assert_eq!(info.title.as_deref(), Some("夜のゲーム配信"));
        // 2026-11-14T01:00:00Z
        assert_eq!(info.started_at_ms, Some(1_794_618_000_000));
    }

    #[test]
    fn live_info_start_time_is_none_when_path_missing_and_overridable() {
        let html = r#"<script>var ytInitialPlayerResponse = {
            "videoDetails": {"videoId": "dQw4w9WgXcQ", "title": "t", "isLive": true},
            "custom": {"begin": "2026-11-14T00:00:00Z"}};</script>"#;
        let info = extract_live_info_from_html(html, &empty_paths()).expect("live");
        assert_eq!(info.started_at_ms, None);
        let mut paths = HashMap::new();
        paths.insert(KEY_START_TIME_PATHS.to_string(), "custom>begin".to_string());
        let info = extract_live_info_from_html(html, &paths).expect("live");
        assert_eq!(info.started_at_ms, Some(1_794_614_400_000));
    }

    #[test]
    fn live_info_is_none_without_is_live_even_with_start_time() {
        // 待機枠(isUpcoming)・終了済み(isLiveContent のみ)は配信中ではない。
        let html = r#"<script>var ytInitialPlayerResponse = {
            "videoDetails": {"videoId": "dQw4w9WgXcQ", "title": "t", "isUpcoming": true, "isLiveContent": true},
            "microformat": {"playerMicroformatRenderer": {"liveBroadcastDetails": {
                "startTimestamp": "2026-11-14T10:00:00+09:00"}}}};</script>"#;
        assert_eq!(extract_live_info_from_html(html, &empty_paths()), None);
        assert_eq!(
            extract_live_info_from_html("<html></html>", &empty_paths()),
            None
        );
    }

    #[test]
    fn live_info_is_not_confirmed_for_upcoming_target_with_other_video_live() {
        // 待機枠(対象)+ 同じ JSON 内の別動画に isLive:true。広い判定では videoId が取れるが、
        // 告知用の confirmed_live は false(Started を送らない)。
        let html = r#"<script>var ytInitialPlayerResponse = {
            "videoDetails": {"videoId": "dQw4w9WgXcQ", "title": "t", "isUpcoming": true},
            "related": [{"videoId": "aaaaaaaaaaa", "isLive": true}]};</script>"#;
        if let Some(info) = extract_live_info_from_html(html, &empty_paths()) {
            assert!(!info.confirmed_live);
        }
        // 近傍文字列フォールバックも未確定。
        let html = r#"{"isLive":true,"videoId":"dQw4w9WgXcQ"}"#;
        let info = extract_live_info_from_html(html, &empty_paths()).expect("wide live");
        assert!(!info.confirmed_live);
        // 対象動画自身の isLive は確定。
        let info = extract_live_info_from_html(LIVE_PAGE, &empty_paths()).expect("live");
        assert!(info.confirmed_live);
    }

    #[test]
    fn extracts_live_video_id_from_canonical_and_og_url() {
        let html = r#"
            <link rel="canonical" href="https://www.youtube.com/watch?v=dQw4w9WgXcQ">
            <meta property="og:url" content="https://www.youtube.com/watch?v=aaaaaaaaaaa">
            <script>{\"isLive\":true}</script>
        "#;
        assert_eq!(
            extract_live_video_id_from_html(html, &empty_paths()),
            Some("dQw4w9WgXcQ".to_string())
        );

        let html = r#"<meta property="og:url" content="https://youtu.be=dQw4w9WgXcQ">"#;
        assert_eq!(extract_live_video_id_from_html(html, &empty_paths()), None);
    }

    #[test]
    fn ignores_canonical_and_og_url_without_live_hint() {
        let html = r#"
            <link rel="canonical" href="https://www.youtube.com/watch?v=dQw4w9WgXcQ">
            <meta property="og:url" content="https://www.youtube.com/watch?v=aaaaaaaaaaa">
        "#;
        assert_eq!(extract_live_video_id_from_html(html, &empty_paths()), None);

        let html = r#"
            <link rel="canonical" href="https://www.youtube.com/watch?v=dQw4w9WgXcQ">
            <script>{"isLiveContent":false}</script>
        "#;
        assert_eq!(extract_live_video_id_from_html(html, &empty_paths()), None);
    }

    #[test]
    fn extracts_live_video_id_from_json_paths() {
        let html = r#"
            var ytInitialPlayerResponse = {
                "videoDetails": {
                    "videoId": "dQw4w9WgXcQ",
                    "isLive": true
                }
            };
        "#;
        assert_eq!(
            extract_live_video_id_from_html(html, &empty_paths()),
            Some("dQw4w9WgXcQ".to_string())
        );
    }

    #[test]
    fn missing_live_video_id_returns_none() {
        let html = r#"
            var ytInitialData = {
                "contents": { "videoRenderer": { "videoId": "dQw4w9WgXcQ" } }
            };
        "#;
        assert_eq!(extract_live_video_id_from_html(html, &empty_paths()), None);

        let html = r#"
            var ytInitialPlayerResponse = {
                "videoDetails": {
                    "videoId": "dQw4w9WgXcQ",
                    "isLiveContent": false
                }
            };
        "#;
        assert_eq!(extract_live_video_id_from_html(html, &empty_paths()), None);
    }

    #[test]
    fn extracts_marker_video_id_only_with_live_hint() {
        let html = r#"{"isLive":true,"videoId":"dQw4w9WgXcQ"}"#;
        assert_eq!(
            extract_live_video_id_from_html(html, &empty_paths()),
            Some("dQw4w9WgXcQ".to_string())
        );

        let html = r#"{"videoId":"dQw4w9WgXcQ"}"#;
        assert_eq!(extract_live_video_id_from_html(html, &empty_paths()), None);

        // isLiveContent は配信タイプ(終了後も true)であり live-now ではないので接続しない。
        let html = r#"{"isLiveContent":true,"videoId":"dQw4w9WgXcQ"}"#;
        assert_eq!(extract_live_video_id_from_html(html, &empty_paths()), None);

        let html = r#"{"isLiveContent":false,"videoId":"dQw4w9WgXcQ"}"#;
        assert_eq!(extract_live_video_id_from_html(html, &empty_paths()), None);
    }

    #[test]
    fn unresolved_live_resolve_is_offline_when_no_active_child() {
        assert!(live_resolve_none_confirms_offline(false, 1));
    }

    #[test]
    fn unresolved_live_resolve_needs_consecutive_misses_with_active_child() {
        assert!(!live_resolve_none_confirms_offline(true, 1));
        assert!(!live_resolve_none_confirms_offline(true, 2));
        assert!(live_resolve_none_confirms_offline(true, 3));
    }
}
