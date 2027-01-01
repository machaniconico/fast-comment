use axum::{
    body::{to_bytes, Body, Bytes},
    extract::{Request, State},
    http::{header, Method, StatusCode},
    response::Response,
    Router,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use fast_comment_lib::acceptance::AppHarness;
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{io::AsyncReadExt, net::TcpListener, sync::Semaphore, task::JoinHandle};

pub(super) const CHARACTERS: [&str; 8] = [
    "zundamon", "metan", "tsumugi", "yukari", "no7", "zunko", "mochiko", "hau",
];
const SECRET: &str = " Seika-test:only ";
const USER: &str = "SeikaServerUser";
const TEXT: &str = "受け入れテストの本文";
const CHANNEL: &str = "youtube:test-channel";
const OTHER_CHANNEL: &str = "youtube:other-channel";

#[derive(Debug, PartialEq, Eq)]
pub(super) struct HttpCall {
    method: Method,
    path: String,
    authorization: Option<String>,
    accept_encoding: Option<String>,
    content_type: Option<String>,
    pub(super) body: Vec<u8>,
}

enum Reply {
    Body(StatusCode, Vec<u8>),
    Redirect(String),
    Disconnect,
    DelayHeaders(Arc<Semaphore>),
    DelayBody(Vec<u8>, Arc<Semaphore>),
    Chunked(usize),
    Hold(Arc<HttpBarrier>, Vec<u8>),
}

struct HttpState {
    calls: Mutex<Vec<HttpCall>>,
    replies: Mutex<VecDeque<Reply>>,
    default: Vec<u8>,
}

pub(super) struct FakeHttp {
    pub(super) url: String,
    state: Arc<HttpState>,
    task: JoinHandle<()>,
}

impl Drop for FakeHttp {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeHttp {
    pub(super) async fn start(default: Vec<u8>) -> Self {
        Self::start_on("127.0.0.1:0", default).await
    }

    async fn start_on(address: &str, default: Vec<u8>) -> Self {
        let listener = TcpListener::bind(address).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(HttpState {
            calls: Mutex::new(Vec::new()),
            replies: Mutex::new(VecDeque::new()),
            default,
        });
        let router = Router::new().fallback(reply_http).with_state(state.clone());
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self { url, state, task }
    }

    fn reply(&self, response: Reply) {
        self.state.replies.lock().unwrap().push_back(response);
    }

    fn fail_save2_twice(&self) {
        for _ in 0..2 {
            self.reply(Reply::Body(
                StatusCode::INTERNAL_SERVER_ERROR,
                b"unavailable".to_vec(),
            ));
        }
    }

    fn json(&self, value: Value) {
        self.reply(Reply::Body(
            StatusCode::OK,
            serde_json::to_vec(&value).unwrap(),
        ));
    }

    pub(super) fn hold(&self, bytes: Vec<u8>) -> Arc<HttpBarrier> {
        let barrier = Arc::new(HttpBarrier {
            entered: Semaphore::new(0),
            release: Semaphore::new(0),
        });
        self.reply(Reply::Hold(barrier.clone(), bytes));
        barrier
    }

    pub(super) fn take(&self) -> Vec<HttpCall> {
        std::mem::take(&mut *self.state.calls.lock().unwrap())
    }
}

pub(super) struct HttpBarrier {
    entered: Semaphore,
    release: Semaphore,
}

impl HttpBarrier {
    pub(super) async fn entered(&self) {
        tokio::time::timeout(Duration::from_secs(2), self.entered.acquire())
            .await
            .expect("held request did not reach the server")
            .unwrap()
            .forget();
    }

    pub(super) fn release(&self) {
        self.release.add_permits(1);
    }
}

async fn reply_http(State(state): State<Arc<HttpState>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let field = |name| {
        parts
            .headers
            .get(name)
            .map(|value| value.to_str().unwrap().to_owned())
    };
    let authority = field(header::AUTHORIZATION);
    let accept_encoding = field(header::ACCEPT_ENCODING);
    let content_type = field(header::CONTENT_TYPE);
    let body = to_bytes(body, 1024 * 1024).await.unwrap().to_vec();
    let is_query = parts.uri.path() == "/audio_query";
    state.calls.lock().unwrap().push(HttpCall {
        method: parts.method,
        path: parts.uri.path_and_query().unwrap().as_str().to_owned(),
        authorization: authority,
        accept_encoding,
        content_type,
        body,
    });
    let reply = state.replies.lock().unwrap().pop_front();
    let response = Response::builder().header(header::CONTENT_TYPE, "application/octet-stream");
    match reply {
        Some(Reply::Body(status, bytes)) => {
            response.status(status).body(Body::from(bytes)).unwrap()
        }
        Some(Reply::Redirect(url)) => response
            .status(302)
            .header(header::LOCATION, url)
            .body(Body::empty())
            .unwrap(),
        Some(Reply::Disconnect) => response
            .body(Body::from_stream(futures_util::stream::once(async {
                Err::<Bytes, _>(std::io::Error::new(
                    std::io::ErrorKind::ConnectionReset,
                    "fixture reset",
                ))
            })))
            .unwrap(),
        Some(Reply::DelayHeaders(release)) => {
            release.acquire().await.unwrap().forget();
            response.body(Body::from(state.default.clone())).unwrap()
        }
        Some(Reply::DelayBody(prefix, release)) => {
            let chunks = futures_util::StreamExt::chain(
                futures_util::stream::once(
                    async move { Ok::<_, std::io::Error>(Bytes::from(prefix)) },
                ),
                futures_util::stream::once(async move {
                    release.acquire().await.unwrap().forget();
                    Ok(Bytes::new())
                }),
            );
            response.body(Body::from_stream(chunks)).unwrap()
        }
        Some(Reply::Chunked(size)) => {
            let chunks = (0..size.div_ceil(1024)).map(move |index| {
                Ok::<_, std::io::Error>(Bytes::from(vec![b'x'; (size - index * 1024).min(1024)]))
            });
            response
                .body(Body::from_stream(futures_util::stream::iter(chunks)))
                .unwrap()
        }
        Some(Reply::Hold(barrier, bytes)) => {
            barrier.entered.add_permits(1);
            barrier.release.acquire().await.unwrap().forget();
            response.body(Body::from(bytes)).unwrap()
        }
        None if is_query => response.body(Body::from("{\"speedScale\":1.0}")).unwrap(),
        None => response.body(Body::from(state.default.clone())).unwrap(),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Packet {
    command: u16,
    speed: i16,
    tone: i16,
    volume: i16,
    voice: i16,
    encoding: u8,
    text: Vec<u8>,
    raw: Vec<u8>,
}

struct FakeBouyomi {
    port: u16,
    packets: Arc<Mutex<Vec<Packet>>>,
    connections: Arc<std::sync::atomic::AtomicUsize>,
    task: JoinHandle<()>,
}

impl Drop for FakeBouyomi {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeBouyomi {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let packets = Arc::new(Mutex::new(Vec::new()));
        let log = packets.clone();
        let connections = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let accepted = connections.clone();
        let task = tokio::spawn(async move {
            let mut readers = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    result = listener.accept() => {
                        let (mut stream, _) = result.unwrap();
                        accepted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let log = log.clone();
                        readers.spawn(async move {
                            while let Ok(command) = stream.read_u16_le().await {
                                let mut packet = Packet {
                                    command, speed: 0, tone: 0, volume: 0, voice: 0,
                                    encoding: 0, text: Vec::new(), raw: command.to_le_bytes().to_vec(),
                                };
                                if command == 1 {
                                    let mut header = [0; 13];
                                    stream.read_exact(&mut header).await.unwrap();
                                    let field = |start| i16::from_le_bytes([header[start], header[start + 1]]);
                                    packet.speed = field(0);
                                    packet.tone = field(2);
                                    packet.volume = field(4);
                                    packet.voice = field(6);
                                    packet.encoding = header[8];
                                    let len = u32::from_le_bytes(header[9..13].try_into().unwrap()) as usize;
                                    assert!(len <= 1024 * 1024, "unexpected Talk length: {len}");
                                    packet.text.resize(len, 0);
                                    stream.read_exact(&mut packet.text).await.unwrap();
                                    packet.raw.extend(header);
                                    packet.raw.extend(&packet.text);
                                }
                                log.lock().unwrap().push(packet);
                            }
                        });
                    }
                    result = readers.join_next(), if !readers.is_empty() => {
                        result.unwrap().unwrap();
                    }
                }
            }
        });
        Self {
            port,
            packets,
            connections,
            task,
        }
    }

    fn accepted_connections(&self) -> usize {
        self.connections.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn take(&self) -> Vec<Packet> {
        assert!(
            !self.task.is_finished(),
            "Bouyomi fixture terminated before observation"
        );
        std::mem::take(&mut *self.packets.lock().unwrap())
    }
}

pub(super) fn pcm(block_peaks: &[i16]) -> Vec<u8> {
    // Mono 16-bit PCM at 8 kHz. Each input value occupies a 20 ms block.
    let size = (block_peaks.len() * 160 * 2) as u32;
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((36 + size).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(8000u32.to_le_bytes());
    bytes.extend(16000u32.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(size.to_le_bytes());
    for value in block_peaks {
        for _ in 0..160 {
            bytes.extend(value.to_le_bytes());
        }
    }
    bytes
}

fn float32_wav(samples: &[f32]) -> Vec<u8> {
    let data_size = (samples.len() * 4) as u32;
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((4 + 24 + 12 + 8 + data_size).to_le_bytes());
    bytes.extend(b"WAVE");
    bytes.extend(b"fmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(3u16.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(48_000u32.to_le_bytes());
    bytes.extend((48_000u32 * 4).to_le_bytes());
    bytes.extend(4u16.to_le_bytes());
    bytes.extend(32u16.to_le_bytes());
    bytes.extend(b"fact");
    bytes.extend(4u32.to_le_bytes());
    bytes.extend((samples.len() as u32).to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(data_size.to_le_bytes());
    for sample in samples {
        bytes.extend(sample.to_le_bytes());
    }
    bytes
}

pub(super) fn config(
    backend: &str,
    seika_url: &str,
    voicevox_url: &str,
    bouyomi_port: u16,
) -> Value {
    json!({
        "tts": {"enabled": true, "backend": backend, "options": {
            "assistantSeikaUrl": seika_url, "assistantSeikaUsername": USER,
            "assistantSeikaCid": 14, "assistantSeikaEffects": {"speed": 1.1, "volume": 0},
            "voicevoxUrl": voicevox_url, "voicevoxSpeaker": 8, "voicevoxAutoLaunch": false,
            "bouyomiHost": "127.0.0.1", "bouyomiPort": bouyomi_port,
            "bouyomiVoice": 1, "bouyomiSpeed": 120, "bouyomiTone": 85, "bouyomiVolume": 72,
            "readName": false, "stripEmoji": false, "omitUrl": false,
            "templates": {"all": "{text}"},
            "webSpeechVoice": "global-voice", "webSpeechVolume": 0.8, "masterVolume": 0.5
        }},
        "credentials": {"assistantSeikaPassword": SECRET},
        "mascot": {"reactionMode": "speakerOnly", "characters": {
            "zundamon": {"enabled": true, "showOnStartup": true},
            "metan": {"enabled": true, "showOnStartup": true},
            "tsumugi": {"enabled": true, "showOnStartup": true},
            "yukari": {"enabled": true, "showOnStartup": true, "assistantSeikaCid": 13},
            "no7": {"enabled": true, "showOnStartup": true},
            "zunko": {"enabled": true, "showOnStartup": true},
            "mochiko": {"enabled": true, "showOnStartup": true},
            "hau": {"enabled": true, "showOnStartup": true}
        }},
        "channels": [
            {"platform":"youtube","channelId":"test-channel","url":"https://www.youtube.com/watch?v=test-channel",
             "overrides":{"ttsVoice":{"assistantSeikaCid":12,"bouyomiVoice":3,"voicevoxSpeaker":7,"webSpeechVoice":"channel-voice"}}},
            {"platform":"youtube","channelId":"other-channel","url":"https://www.youtube.com/watch?v=other-channel"}
        ]
    })
}

// Required application-side test seam. Bind AppHarness to the existing
// IPC, config and worker entry points. The seam supplies draw indices, a
// monotonic clock, barriers and event capture. HTTP/TCP use real sockets.
pub(super) async fn load(config: &Value) -> (TempDir, AppHarness) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.json"),
        serde_json::to_vec(config).unwrap(),
    )
    .unwrap();
    let app = AppHarness::open(dir.path()).await.unwrap();
    (dir, app)
}

struct Fixture {
    _dir: TempDir,
    app: AppHarness,
    seika: FakeHttp,
    vox: FakeHttp,
    bouyomi: FakeBouyomi,
    original: Value,
    wav: Vec<u8>,
}

impl Fixture {
    async fn with(backend: &str, edit: impl FnOnce(&mut Value)) -> Self {
        let wav = pcm(&[0, i16::MIN, 0, i16::MAX]);
        let seika = FakeHttp::start(wav.clone()).await;
        let vox = FakeHttp::start(pcm(&[0, 512])).await;
        let bouyomi = FakeBouyomi::start().await;
        let mut original = config(backend, &seika.url, &vox.url, bouyomi.port);
        edit(&mut original);
        let (_dir, app) = load(&original).await;
        Self {
            _dir,
            app,
            seika,
            vox,
            bouyomi,
            original,
            wav,
        }
    }

    async fn new(backend: &str) -> Self {
        Self::with(backend, |_| {}).await
    }

    async fn say(&self, character: &str, text: &str) {
        self.enqueue(character, text).await;
        self.app.settle().await;
    }

    async fn enqueue(&self, character: &str, text: &str) {
        self.app
            .draw_index(CHARACTERS.iter().position(|id| *id == character).unwrap());
        self.app.admit(comment(CHANNEL, text)).await;
    }

    async fn listener(&self, voice: Value) -> Value {
        ipc(
            &self.app,
            "set_listener_voice",
            json!({"platform":"youtube","authorId":"viewer","voice":voice}),
        )
        .await
    }

    async fn channel(&self, voice: Value) {
        let revision = get(&self.app).await["revision"].clone();
        ipc(
            &self.app,
            "set_channel_overrides",
            json!({
                "key":CHANNEL,"baseRevision":revision,"overrides":{"ttsVoice":voice}
            }),
        )
        .await;
    }

    async fn drain_wav(&self) {
        self.app.advance(Duration::from_millis(200)).await;
        self.app.settle().await;
    }

    fn no_requests(&self) {
        assert!(self.seika.take().is_empty());
        assert!(self.vox.take().is_empty());
        assert!(self.bouyomi.take().is_empty());
    }
}

pub(super) fn comment(channel: &str, text: &str) -> Value {
    json!({
        "channelKey":channel,"platform":"youtube","authorId":"viewer",
        "authorName":"閲覧者","kind":"normal","text":text
    })
}

pub(super) async fn ipc(app: &AppHarness, command: &str, args: Value) -> Value {
    app.invoke("main", command, args)
        .await
        .unwrap_or_else(|err| panic!("{command}: {err:?}"))
}

pub(super) async fn get(app: &AppHarness) -> Value {
    ipc(app, "get_config", json!({})).await
}

pub(super) async fn save(app: &AppHarness, change: impl FnOnce(&mut Value)) -> Value {
    let mut state = get(app).await;
    change(&mut state["config"]);
    ipc(
        app,
        "update_config",
        json!({
            "newConfig":state["config"], "baseRevision":state["revision"]
        }),
    )
    .await
}

async fn probe(
    app: &AppHarness,
    url: &str,
    username: &str,
    password: Option<&str>,
) -> Result<Value, Value> {
    let mut args = json!({"url":url,"username":username});
    if let Some(password) = password {
        args["password"] = json!(password);
    }
    app.invoke("main", "probe_assistant_seika", args).await
}

fn basic(username: &str, password: &str) -> String {
    format!(
        "Basic {}",
        STANDARD.encode(format!("{username}:{password}"))
    )
}

fn assert_retried_post(mut calls: Vec<HttpCall>, cid: u32, text: &str, effects: Value) {
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0], calls[1]);
    calls.pop();
    assert_post(calls, cid, text, effects);
}

fn assert_post(calls: Vec<HttpCall>, cid: u32, text: &str, effects: Value) {
    assert_eq!(calls.len(), 1, "{calls:?}");
    let call = &calls[0];
    assert_eq!(call.method, Method::POST);
    assert_eq!(call.path, format!("/SAVE2/{cid}"));
    assert_eq!(
        call.authorization.as_deref(),
        Some(basic(USER, SECRET).as_str())
    );
    assert_eq!(call.accept_encoding.as_deref(), Some("identity"));
    let content_type = call.content_type.as_deref().unwrap();
    assert_eq!(content_type.split(';').next(), Some("application/json"));
    let body: Value = serde_json::from_slice(&call.body).unwrap();
    assert_eq!(body["talktext"], text);
    assert_eq!(
        body.as_object().unwrap().len(),
        if effects.is_null() { 1 } else { 2 }
    );
    if effects.is_null() {
        assert!(body.get("effects").is_none());
    } else {
        assert_effects(&body["effects"], &effects);
    }
}

fn assert_effects(actual: &Value, expected: &Value) {
    let actual = actual.as_object().unwrap();
    let expected = expected.as_object().unwrap();
    assert_eq!(
        actual.keys().collect::<Vec<_>>(),
        expected.keys().collect::<Vec<_>>()
    );
    for (name, value) in expected {
        assert!(
            (actual[name].as_f64().unwrap() - value.as_f64().unwrap()).abs() < 1e-6,
            "{name}"
        );
    }
}

fn assert_get(calls: Vec<HttpCall>, authorization: &str) {
    assert_eq!(calls.len(), 1, "{calls:?}");
    let call = &calls[0];
    assert_eq!(call.method, Method::GET);
    assert_eq!(call.path, "/AVATOR2");
    assert_eq!(call.authorization.as_deref(), Some(authorization));
    assert_eq!(call.accept_encoding.as_deref(), Some("identity"));
    assert!(call.body.is_empty());
}

fn assert_talk(packets: Vec<Packet>, voice: i16, text: &str) {
    assert_eq!(packets.len(), 1, "{packets:?}");
    let packet = &packets[0];
    assert_eq!(
        (
            packet.command,
            packet.speed,
            packet.tone,
            packet.volume,
            packet.voice,
            packet.encoding
        ),
        (1, 120, 85, 36, voice, 0)
    );
    assert_eq!(packet.text, text.as_bytes());
    assert_eq!(packet.raw.len(), 15 + text.len());
}

pub(super) fn audio(app: &AppHarness) -> Value {
    let events = app.take_events("tts-audio");
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["target"], "main");
    let payload = &events[0]["payload"];
    assert_eq!(payload.as_object().unwrap().len(), 2);
    uuid::Uuid::parse_str(payload["utteranceId"].as_str().unwrap()).unwrap();
    assert!(payload["wavBase64"].is_string());
    payload.clone()
}

pub(super) async fn playback(app: &AppHarness, event: &Value, status: &str, position_ms: u32) {
    assert_eq!(
        ipc(
            app,
            "mascot_tts_playback",
            json!({"playback":{
                "utteranceId":event["utteranceId"],"status":status,"positionMs":position_ms
            }})
        )
        .await,
        Value::Null
    );
    app.advance(Duration::from_millis(16)).await;
    app.settle().await;
}

fn assert_web(app: &AppHarness, text: &str, listener: bool) {
    let events = app.take_events("tts-speak");
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["target"], "main");
    let payload = &events[0]["payload"];
    assert_eq!(payload["text"], text);
    if listener {
        assert_eq!(payload["voice"], "listener-voice");
        assert!((payload["rate"].as_f64().unwrap() - 1.2).abs() < 1e-6);
        assert!((payload["pitch"].as_f64().unwrap() - 0.9).abs() < 1e-6);
    } else {
        assert_eq!(payload["voice"], "global-voice");
    }
    assert!((payload["volume"].as_f64().unwrap() - 0.4).abs() < 1e-6);
    assert!(app.take_events("tts-audio").is_empty());
}

fn assert_redacted(value: &Value, url: &str, text: &str) {
    let rendered = serde_json::to_string(value).unwrap();
    for secret in [SECRET, SECRET.trim(), &basic(USER, SECRET), url, text] {
        assert!(
            !rendered.contains(secret),
            "found sensitive material in response"
        );
    }
}

fn assert_error(error: &Value, code: &str) {
    assert_eq!(error.as_object().unwrap().len(), 2);
    assert_eq!(error["code"], code);
    assert!(!error["message"].as_str().unwrap().trim().is_empty());
}

fn assert_field_error(error: &Value, path: &str, raw: &Value) {
    let rendered = error.to_string();
    assert!(rendered.contains(path), "{error:?}");
    if let Some(raw) = raw.as_str() {
        assert!(!rendered.contains(raw), "{error:?}");
    }
}

#[tokio::test]
async fn seika_config_roundtrips_native_fields_and_zero_cid() {
    let fixture = Fixture::new("assistantSeika").await;
    let app = &fixture.app;
    let voice = json!({"assistantSeikaCid":0,"voicevoxSpeaker":8,"bouyomiVoice":3,"webSpeechVoice":"channel-voice"});
    fixture.listener(voice.clone()).await;
    fixture.channel(voice.clone()).await;
    app.flush_listeners().await.unwrap();
    for backend in ["assistantSeika", "bouyomi", "voicevox", "webSpeech"] {
        let result = save(app, |cfg| {
            cfg["tts"]["backend"] = json!(backend);
            cfg["tts"]["options"]["assistantSeikaCid"] = json!(0);
            cfg["tts"]["options"]["assistantSeikaEffects"] =
                json!({"speed":1.1,"volume":0,"pitch":null,"intonation":null});
            cfg["mascot"]["characters"]["yukari"]["assistantSeikaCid"] = json!(0);
        })
        .await;
        let reopened = AppHarness::open(fixture._dir.path()).await.unwrap();
        let loaded = get(&reopened).await;
        assert_eq!(loaded["config"], result["config"]);
        assert_eq!(loaded["config"]["tts"]["backend"], backend);
        let options = &loaded["config"]["tts"]["options"];
        assert_eq!(options["assistantSeikaCid"], 0);
        assert_effects(
            &options["assistantSeikaEffects"],
            &json!({"speed":1.1,"volume":0}),
        );
        for (name, value) in fixture.original["tts"]["options"].as_object().unwrap() {
            if name.starts_with("bouyomi") || name.starts_with("voicevox") {
                assert_eq!(&options[name], value, "{name}");
            }
        }
        assert_eq!(
            loaded["config"]["mascot"]["characters"]["yukari"]["assistantSeikaCid"],
            0
        );
        assert_eq!(
            loaded["config"]["channels"][0]["overrides"]["ttsVoice"],
            voice
        );
        assert_eq!(
            reopened.listener("youtube", "viewer").await["ttsVoice"],
            voice
        );
        assert_eq!(
            app.disk_config().await["credentials"]["assistantSeikaPassword"],
            SECRET
        );
    }
    fixture
        .channel(json!({"assistantSeikaCid":null,"bouyomiVoice":3}))
        .await;
    save(app, |cfg| {
        cfg["tts"]["options"]["assistantSeikaCid"] = Value::Null;
        cfg["tts"]["options"]["assistantSeikaEffects"] =
            json!({"speed":null,"pitch":null,"volume":null,"intonation":null});
        cfg["mascot"]["characters"]["yukari"]["assistantSeikaCid"] = Value::Null;
    })
    .await;
    let disk = app.disk_config().await;
    assert!(disk["tts"]["options"].get("assistantSeikaCid").is_none());
    assert_eq!(disk["tts"]["options"]["assistantSeikaEffects"], json!({}));
    assert!(disk["mascot"]["characters"]["yukari"]
        .get("assistantSeikaCid")
        .is_none());
    assert_eq!(
        disk["channels"][0]["overrides"]["ttsVoice"],
        json!({"bouyomiVoice":3})
    );
}

#[tokio::test]
async fn seika_config_rejects_invalid_cid_types_and_effects_by_path() {
    let fixture = Fixture::new("bouyomi").await;
    let app = &fixture.app;
    let before = get(app).await;
    let disk = app.disk_bytes().await;
    let effective = app.effective_config().await;
    let mut cases = Vec::new();
    for path in [
        "/tts/options/assistantSeikaCid",
        "/mascot/characters/yukari/assistantSeikaCid",
        "/channels/0/overrides/ttsVoice/assistantSeikaCid",
    ] {
        for invalid in [
            json!(-1),
            json!(1.5),
            json!(4294967296u64),
            json!("42"),
            json!([]),
        ] {
            cases.push((path, invalid));
        }
    }
    cases.extend([
        ("/tts/options/assistantSeikaEffects", json!([])),
        (
            "/tts/options/assistantSeikaEffects",
            json!("effect fixture"),
        ),
        ("/tts/options/assistantSeikaEffects/speed", json!(0)),
        ("/tts/options/assistantSeikaEffects/volume", json!(-0.1)),
        (
            "/tts/options/assistantSeikaUsername",
            json!("user\u{0007}private"),
        ),
    ]);
    for (path, invalid) in cases {
        let mut config = before["config"].clone();
        *config
            .pointer_mut(path)
            .unwrap_or_else(|| panic!("fixture path missing: {path}")) = invalid.clone();
        let error = app
            .invoke(
                "main",
                "update_config",
                json!({
                    "newConfig":config,"baseRevision":before["revision"]
                }),
            )
            .await
            .unwrap_err();
        assert_field_error(&error, &path[1..].replace('/', "."), &invalid);
        assert_eq!(get(app).await["revision"], before["revision"]);
        assert_eq!(app.disk_bytes().await, disk);
        assert_eq!(app.effective_config().await, effective);
    }
    let error = app.invoke("main", "update_config", json!({
        "newConfig":before["config"],"baseRevision":before["revision"],"assistantSeikaPassword":"secret\u{0007}bad"
    })).await.unwrap_err();
    assert_field_error(
        &error,
        "credentials.assistantSeikaPassword",
        &json!("secret\u{0007}bad"),
    );
    assert_eq!(app.disk_bytes().await, disk);
    for cid in [None, Some(Value::Null), Some(json!(0))] {
        save(app, |cfg| {
            let options = cfg["tts"]["options"].as_object_mut().unwrap();
            options.remove("assistantSeikaCid");
            if let Some(value) = cid {
                options.insert("assistantSeikaCid".into(), value);
            }
            options.insert(
                "assistantSeikaEffects".into(),
                json!({"speed":1.1,"volume":0,"pitch":0.5,"intonation":0}),
            );
        })
        .await;
    }
}

async fn preview(app: &AppHarness, state: &Value, seq: u64, patch: Value) -> Result<Value, Value> {
    app.invoke("main", "preview_config", json!({
        "baseRevision":state["revision"],"epoch":state["previewSync"]["epoch"],"seq":seq,"patch":patch
    })).await
}

#[tokio::test]
async fn seika_preview_uses_one_snapshot_and_blocks_stale_patches() {
    let f = Fixture::new("bouyomi").await;
    let patch = json!({
        "tts":{"backend":"bouyomi","options":{"bouyomiVoice":6}},
        "mascot":{"characters":{"yukari":{"assistantSeikaCid":99,"flipX":true,"alwaysOnTop":false}}}
    });
    f.channel(json!({})).await;
    let before = get(&f.app).await;
    let disk = f.app.disk_bytes().await;
    let release = f.seika.hold(f.wav.clone());
    f.enqueue("yukari", TEXT).await;
    release.entered().await;
    preview(&f.app, &before, 1, patch.clone()).await.unwrap();
    assert_eq!(f.app.disk_bytes().await, disk);
    assert_eq!(get(&f.app).await["revision"], before["revision"]);
    let snapshot = ipc(&f.app, "mascot_snapshot", json!({})).await;
    assert_eq!(snapshot["windows"][3]["flipX"], true);
    assert_eq!(snapshot["windows"][3]["alwaysOnTop"], false);
    preview(&f.app, &before, 2, json!({"tts":{"backend":"none"}}))
        .await
        .unwrap();
    release.release();
    f.app.settle().await;
    assert_post(f.seika.take(), 13, TEXT, json!({"speed":1.1,"volume":0}));
    let _ = audio(&f.app);
    f.drain_wav().await;
    preview(&f.app, &before, 3, patch.clone()).await.unwrap();
    f.say("yukari", TEXT).await;
    assert_post(f.seika.take(), 99, TEXT, json!({"speed":1.1,"volume":0}));
    let _ = audio(&f.app);
    f.drain_wav().await;
    f.say("metan", TEXT).await;
    assert_talk(f.bouyomi.take(), 6, TEXT);

    ipc(
        &f.app,
        "clear_config_preview",
        json!({"epoch":before["previewSync"]["epoch"],"seq":5}),
    )
    .await;
    let stale = preview(&f.app, &before, 4, patch.clone()).await;
    if let Ok(reply) = stale {
        assert!(reply["appliedPatch"].as_object().unwrap().is_empty());
    }
    assert_eq!(
        f.app.effective_config().await["tts"],
        before["config"]["tts"]
    );
    let restored = ipc(&f.app, "mascot_snapshot", json!({})).await;
    assert_eq!(restored["windows"][3]["flipX"], false);
    assert_eq!(restored["windows"][3]["alwaysOnTop"], true);
    f.say("metan", TEXT).await;
    assert_talk(f.bouyomi.take(), 1, TEXT);
    f.say("yukari", TEXT).await;
    assert_post(f.seika.take(), 13, TEXT, json!({"speed":1.1,"volume":0}));
    let _ = audio(&f.app);
    f.drain_wav().await;
    let state = get(&f.app).await;
    preview(&f.app, &state, 6, patch).await.unwrap();
    f.app.fail_next_config_write();
    let mut new_config = state["config"].clone();
    new_config["tts"]["options"]["bouyomiVoice"] = json!(6);
    f.app
        .invoke(
            "main",
            "update_config",
            json!({
                "newConfig":new_config,"baseRevision":state["revision"],
                "previewBarrier":{"epoch":state["previewSync"]["epoch"],"seq":6}
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(
        f.app.effective_config().await["tts"]["options"]["bouyomiVoice"],
        6
    );
    assert_eq!(
        f.app.effective_config().await["mascot"]["characters"]["yukari"]["assistantSeikaCid"],
        99
    );
    assert_eq!(f.app.disk_bytes().await, disk);
    assert_eq!(get(&f.app).await["revision"], before["revision"]);
}

#[tokio::test]
async fn seika_credentials_are_write_only_and_revision_guarded() {
    let f = Fixture::new("assistantSeika").await;
    let app = &f.app;
    let state = get(app).await;
    let password = " New Secret:765 ";
    let updated = ipc(
        app,
        "update_config",
        json!({
            "newConfig":state["config"],"baseRevision":state["revision"],
            "assistantSeikaPassword":password
        }),
    )
    .await;
    assert_eq!(
        app.disk_config().await["credentials"]["assistantSeikaPassword"],
        password
    );
    for response in [
        updated.clone(),
        get(app).await,
        app.import_config(json!({})).await.unwrap(),
        app.restore_config(json!({})).await.unwrap(),
    ] {
        assert_eq!(response["assistantSeikaPasswordConfigured"], true);
        assert!(response["config"]["credentials"]
            .get("assistantSeikaPassword")
            .is_none());
        assert!(!response.to_string().contains(password));
    }
    assert!(!format!("{app:?}").contains(password));
    assert!(!format!("{:?}", app.take_all_events()).contains(password));
    f.seika.json(json!([]));
    assert_eq!(
        probe(app, &f.seika.url, USER, None).await.unwrap(),
        json!({"speakers":[]})
    );
    assert_get(f.seika.take(), &basic(USER, password));
    let saved = save(app, |_| {}).await;
    assert_eq!(
        app.disk_config().await["credentials"]["assistantSeikaPassword"],
        password
    );
    let bytes = app.disk_bytes().await;
    let bad_args =
        json!({"newConfig":[],"baseRevision":state["revision"],"assistantSeikaPassword":[]});
    let stale = app
        .invoke("main", "update_config", bad_args)
        .await
        .unwrap_err();
    assert_eq!(stale["code"], "revisionConflict");
    app.invoke("mascot-yukari", "update_config", json!({
        "newConfig":saved["config"],"baseRevision":saved["revision"],"assistantSeikaPassword":"forbidden"
    })).await.unwrap_err();
    assert_eq!(
        app.invoke("mascot-yukari", "get_config", json!({}))
            .await
            .ok()
            .and_then(|reply| reply.get("assistantSeikaPasswordConfigured").cloned()),
        None
    );
    preview(
        app,
        &saved,
        1,
        json!({"credentials":{"assistantSeikaPassword":password}}),
    )
    .await
    .unwrap_err();
    let mut config = saved["config"].clone();
    config["credentials"]["assistantSeikaPassword"] = json!(password);
    app.invoke(
        "main",
        "update_config",
        json!({"newConfig":config,"baseRevision":saved["revision"]}),
    )
    .await
    .unwrap_err();
    assert_eq!(app.disk_bytes().await, bytes);
    let cleared = ipc(
        app,
        "update_config",
        json!({
            "newConfig":saved["config"],"baseRevision":saved["revision"],"assistantSeikaPassword":""
        }),
    )
    .await;
    assert_eq!(cleared["assistantSeikaPasswordConfigured"], false);
    assert!(
        app.disk_config().await["credentials"]["assistantSeikaPassword"]
            .as_str()
            .unwrap_or("")
            .is_empty()
    );
}

#[tokio::test]
async fn seika_credentials_stay_bound_to_saved_origin_and_username() {
    let f = Fixture::new("assistantSeika").await;
    let other = FakeHttp::start(f.wav.clone()).await;
    let app = &f.app;
    let before = get(app).await;
    let disk = app.disk_bytes().await;
    for (index, (url, username)) in [(&other.url, USER), (&f.seika.url, "other-user")]
        .into_iter()
        .enumerate()
    {
        assert_error(
            &probe(app, url, username, None).await.unwrap_err(),
            "missingCredentials",
        );
        preview(
            app,
            &before,
            index as u64 + 1,
            json!({
                "tts":{"options":{"assistantSeikaUrl":url,"assistantSeikaUsername":username}}
            }),
        )
        .await
        .unwrap();
        f.say("yukari", TEXT).await;
        assert_web(app, TEXT, false);
        assert!(f.seika.take().is_empty());
        assert!(other.take().is_empty());
        assert_eq!(app.disk_bytes().await, disk);
    }
    let new_secret = " B:new credential ";
    other.json(json!([{"cid":0,"name":new_secret,"prod":basic(USER, new_secret)}]));
    let response = probe(app, &other.url, USER, Some(new_secret))
        .await
        .unwrap();
    assert!(!response.to_string().contains(new_secret.trim()));
    assert!(!response
        .to_string()
        .contains(&STANDARD.encode(format!("{USER}:{new_secret}"))));
    assert_get(other.take(), &basic(USER, new_secret));
    assert_eq!(app.disk_bytes().await, disk);
    assert_eq!(get(app).await["revision"], before["revision"]);
    assert!(!app.take_logs().join("\n").contains(new_secret.trim()));
    let mut config = before["config"].clone();
    config["tts"]["options"]["assistantSeikaUrl"] = json!(other.url);
    app.invoke(
        "main",
        "update_config",
        json!({"newConfig":config,"baseRevision":before["revision"]}),
    )
    .await
    .unwrap_err();
    assert_eq!(app.disk_bytes().await, disk);
    ipc(
        app,
        "update_config",
        json!({
            "newConfig":config,"baseRevision":before["revision"],"assistantSeikaPassword":new_secret
        }),
    )
    .await;
    other.json(json!([]));
    probe(app, &other.url, USER, None).await.unwrap();
    assert_get(other.take(), &basic(USER, new_secret));
}

#[tokio::test]
async fn seika_portability_keeps_local_connection_and_redacts_credentials() {
    let f = Fixture::new("assistantSeika").await;
    let app = &f.app;
    let state = get(app).await;
    let mut with_reflections = state["config"].clone();
    with_reflections["tts"]["options"]["webSpeechVoice"] = json!(SECRET);
    save(app, |config| *config = with_reflections).await;
    let exported = app.export_config().await.unwrap();
    let backup = app.backup_zip().await.unwrap();
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(backup)).unwrap();
    assert!(!archive.is_empty());
    let mut zip_config = None;
    for index in 0..archive.len() {
        use std::io::Read;
        let mut entry = archive.by_index(index).unwrap();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        if entry
            .enclosed_name()
            .and_then(|path| path.file_name().map(|name| name == "config.json"))
            == Some(true)
        {
            assert!(zip_config
                .replace(serde_json::from_slice::<Value>(&bytes).unwrap())
                .is_none());
        }
        let text = String::from_utf8_lossy(&bytes);
        for private in [SECRET.trim(), &basic(USER, SECRET), &f.seika.url, USER] {
            assert!(!text.contains(private), "secret in {}", entry.name());
        }
    }
    for private in [SECRET.trim(), &basic(USER, SECRET), &f.seika.url, USER] {
        assert!(!exported.to_string().contains(private));
    }
    for portable in [
        &exported,
        &zip_config.expect("missing config.json in portable ZIP"),
    ] {
        let options = &portable["tts"]["options"];
        assert!(options.get("assistantSeikaUrl").is_none());
        assert!(options.get("assistantSeikaUsername").is_none());
        assert_eq!(options["assistantSeikaCid"], 14);
        assert_effects(
            &options["assistantSeikaEffects"],
            &json!({"speed":1.1,"volume":0}),
        );
    }
    let imported = json!({"tts":{"backend":"bouyomi","options":{
        "assistantSeikaUrl":"http://127.0.0.1:12345","assistantSeikaUsername":"foreign-user",
        "assistantSeikaCid":0,"assistantSeikaEffects":{"pitch":0.7}
    }},"credentials":{"assistantSeikaPassword":"foreign-password"}});
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    writer
        .start_file("config.json", zip::write::SimpleFileOptions::default())
        .unwrap();
    serde_json::to_writer(&mut writer, &imported).unwrap();
    let foreign_zip = writer.finish().unwrap().into_inner();
    for restore in [false, true] {
        let result = if restore {
            app.restore_zip(&foreign_zip).await.unwrap()
        } else {
            app.import_config(imported.clone()).await.unwrap()
        };
        assert_eq!(result["assistantSeikaPasswordConfigured"], true);
        let options = &result["config"]["tts"]["options"];
        assert_eq!(options["assistantSeikaUrl"], f.seika.url);
        assert_eq!(options["assistantSeikaUsername"], USER);
        assert_eq!(options["assistantSeikaCid"], 0);
        assert_effects(&options["assistantSeikaEffects"], &json!({"pitch":0.7}));
        assert_eq!(
            app.disk_config().await["credentials"]["assistantSeikaPassword"],
            SECRET
        );
        assert!(!result.to_string().contains("foreign-password"));
    }
}

#[tokio::test]
async fn seika_url_accepts_only_canonical_local_http_origins() {
    let f = Fixture::new("assistantSeika").await;
    let ipv6 = FakeHttp::start_on("[::1]:0", Vec::new()).await;
    let app = &f.app;
    for (input, canonical) in [
        ("".into(), "http://localhost:7180".into()),
        (format!("  {}/  ", f.seika.url), f.seika.url.clone()),
        (
            format!(
                "http://LOCALHOST:{}/",
                f.seika.url.rsplit(':').next().unwrap()
            ),
            f.seika.url.replace("127.0.0.1", "localhost"),
        ),
        (format!("{}/", ipv6.url), ipv6.url.clone()),
        ("http://127.0.0.1:80".into(), "http://127.0.0.1:80".into()),
    ] {
        let mut state = get(app).await;
        state["config"]["tts"]["options"]["assistantSeikaUrl"] = json!(input);
        let saved = ipc(app, "update_config", json!({
            "newConfig":state["config"],"baseRevision":state["revision"],"assistantSeikaPassword":SECRET
        })).await;
        assert_eq!(
            saved["config"]["tts"]["options"]["assistantSeikaUrl"],
            canonical
        );
        let server = if canonical == ipv6.url {
            Some(&ipv6)
        } else if canonical == f.seika.url
            || canonical == f.seika.url.replace("127.0.0.1", "localhost")
        {
            Some(&f.seika)
        } else {
            None
        };
        if let Some(server) = server {
            server.json(json!([]));
            assert_eq!(
                probe(app, &input, USER, None).await.unwrap(),
                json!({"speakers":[]})
            );
            assert_get(server.take(), &basic(USER, SECRET));
        }
    }
    let state = get(app).await;
    let bytes = app.disk_bytes().await;
    let port = f.seika.url.rsplit(':').next().unwrap();
    let invalid = [
        "http://192.168.0.10:7180".into(),
        "http://example.com:7180".into(),
        "http://169.254.169.254:7180".into(),
        "http://127.0.0.1".into(),
        "http://127.0.0.1:0".into(),
        "http://localhost:65536".into(),
        format!("https://127.0.0.1:{port}"),
        format!("http://user@127.0.0.1:{port}"),
        format!("{}/AVATOR2", f.seika.url),
        format!("{}/?query=x", f.seika.url),
        format!("{}/#x", f.seika.url),
        format!("{}/\\", f.seika.url),
        format!("http://127.1:{port}"),
        format!("http://2130706433:{port}"),
        format!("http://0x7f000001:{port}"),
        format!("http://[::ffff:127.0.0.1]:{port}"),
        format!("http://%31%32%37.0.0.1:{port}"),
        format!("http://local\thost:{port}"),
    ];
    for (index, url) in invalid.into_iter().enumerate() {
        let mut candidate = state["config"].clone();
        candidate["tts"]["options"]["assistantSeikaUrl"] = json!(url);
        let save_error = app.invoke("main", "update_config", json!({
            "newConfig":candidate,"baseRevision":state["revision"],"assistantSeikaPassword":SECRET
        })).await.unwrap_err();
        assert_field_error(&save_error, "tts.options.assistantSeikaUrl", &json!(url));
        let preview_error = preview(
            app,
            &state,
            index as u64 + 1,
            json!({
                "tts":{"options":{"assistantSeikaUrl":url}}
            }),
        )
        .await
        .unwrap_err();
        assert_field_error(&preview_error, "tts.options.assistantSeikaUrl", &json!(url));
        assert_error(
            &probe(app, &url, USER, Some(SECRET)).await.unwrap_err(),
            "invalidInput",
        );
        assert_error(
            &app.seika_synthesize_unvalidated(&url, USER, SECRET, 0, TEXT)
                .await
                .unwrap_err(),
            "invalidInput",
        );
        assert!(f.seika.take().is_empty());
        assert_eq!(app.disk_bytes().await, bytes);
    }
}

#[tokio::test]
async fn seika_transport_ignores_proxy_and_never_follows_redirect() {
    const CHILD_URL: &str = "FAST_COMMENT_SEIKA_ACCEPTANCE_CHILD_URL";
    if let Ok(url) = std::env::var(CHILD_URL) {
        let (_dir, app) = load(&config("assistantSeika", &url, &url, 1)).await;
        assert_eq!(
            probe(&app, &url, USER, None).await.unwrap(),
            json!({"speakers":[]})
        );
        app.draw_index(3);
        app.admit(comment(CHANNEL, TEXT)).await;
        app.settle().await;
        let _ = audio(&app);
        app.advance(Duration::from_millis(200)).await;
        assert_error(
            &probe(&app, &url, USER, None).await.unwrap_err(),
            "badStatus",
        );
        app.admit(comment(CHANNEL, TEXT)).await;
        app.settle().await;
        assert_web(&app, TEXT, false);
        return;
    }
    let server = FakeHttp::start(pcm(&[0, 100])).await;
    let proxy = FakeHttp::start(Vec::new()).await;
    let redirect = FakeHttp::start(Vec::new()).await;
    server.json(json!([]));
    server.reply(Reply::Body(StatusCode::OK, pcm(&[0, 100])));
    server.reply(Reply::Redirect(format!(
        "{}/redirected-probe",
        redirect.url
    )));
    server.reply(Reply::Redirect(format!("{}/redirected-post", redirect.url)));
    let outcome = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "assistant_seika::seika_transport_ignores_proxy_and_never_follows_redirect",
        ])
        .env(CHILD_URL, server.url.replace("127.0.0.1", "localhost"))
        .env("HTTP_PROXY", &proxy.url)
        .env("http_proxy", &proxy.url)
        .env("ALL_PROXY", &proxy.url)
        .env("all_proxy", &proxy.url)
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .kill_on_drop(true)
        .output()
        .await
        .unwrap();
    assert!(
        outcome.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&outcome.stdout),
        String::from_utf8_lossy(&outcome.stderr)
    );
    let calls = server.take();
    assert_eq!(
        calls
            .iter()
            .map(|call| call.path.as_str())
            .collect::<Vec<_>>(),
        ["/AVATOR2", "/SAVE2/12", "/AVATOR2", "/SAVE2/12"]
    );
    assert!(calls
        .iter()
        .all(|call| call.authorization.as_deref() == Some(basic(USER, SECRET).as_str())));
    assert!(proxy.take().is_empty());
    assert!(redirect.take().is_empty());
}

#[tokio::test]
async fn seika_avator2_parses_arrays_envelopes_maps_and_partial_rows() {
    let f = Fixture::new("assistantSeika").await;
    let rows = json!([
        {"cid":"42","name":"  話\u{0007}者  ","prod":" 製品 ","unknown":true},
        {"cid":0,"name":"   "},{"cid":42,"name":"duplicate"},
        {"cid":"１２"},{"cid":-1},{"cid":4294967296u64},{"cid":1.5},{"cid":"x"}
    ]);
    let expected = json!({"speakers":[
        {"cid":0,"name":"CID 0","prod":null},{"cid":42,"name":"話者","prod":"製品"}
    ]});
    for value in [
        rows.clone(),
        json!({"avators":rows}),
        json!({"avatars":rows}),
    ] {
        f.seika.json(value);
        assert_eq!(
            probe(&f.app, &f.seika.url, USER, None).await.unwrap(),
            expected
        );
        assert_get(f.seika.take(), &basic(USER, SECRET));
    }
    let map = json!({
        "0":{"name":"","extra":true},
        "10":{"cid":"42","name":"話者","prod":"製品"},
        "20":{"cid":42,"name":"duplicate"},
        "91":{"cid":null,"name":"invalid explicit cid"},
        "40":{"cid":-1,"name":"invalid cid"},
        "unknown":{"name":"invalid key"}
    });
    for value in [map.clone(), json!({"avators":map}), json!({"avatars":map})] {
        f.seika.json(value);
        assert_eq!(
            probe(&f.app, &f.seika.url, USER, None).await.unwrap(),
            expected
        );
        assert_get(f.seika.take(), &basic(USER, SECRET));
    }
    f.seika.json(Value::Array(
        (0..1026)
            .rev()
            .map(|cid| json!({"cid":cid,"name":"あ".repeat(129),"prod":"い".repeat(129)}))
            .collect(),
    ));
    let capped = probe(&f.app, &f.seika.url, USER, None).await;
    // A compact body isolates the speaker-count cap from the byte cap.
    assert_error(&capped.unwrap_err(), "responseTooLarge");
    assert_get(f.seika.take(), &basic(USER, SECRET));
    let mut rows: Vec<_> = (0..1026).rev().map(|cid| json!({"cid":cid})).collect();
    rows[1025] = json!({"cid":0,"name":"あ".repeat(129),"prod":"い".repeat(129)});
    f.seika.json(json!(rows));
    let result = probe(&f.app, &f.seika.url, USER, None).await.unwrap();
    let speakers = result["speakers"].as_array().unwrap();
    assert_eq!(
        speakers
            .iter()
            .map(|row| row["cid"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        (0..1024).collect::<Vec<_>>()
    );
    assert_eq!(speakers[0]["name"], "あ".repeat(128));
    assert_eq!(speakers[0]["prod"], "い".repeat(128));
    assert_get(f.seika.take(), &basic(USER, SECRET));

    for value in [
        json!([]),
        json!({}),
        json!({"avators":{}}),
        json!({"avatars":[]}),
    ] {
        f.seika.json(value);
        assert_eq!(
            probe(&f.app, &f.seika.url, USER, None).await.unwrap(),
            json!({"speakers":[]})
        );
        assert_get(f.seika.take(), &basic(USER, SECRET));
    }
    for value in [
        json!("root"),
        json!({"version":"1"}),
        json!({"avatars":false}),
        json!([{"cid":"bad"}]),
    ] {
        f.seika.json(value);
        assert_error(
            &probe(&f.app, &f.seika.url, USER, None).await.unwrap_err(),
            "invalidResponse",
        );
        assert_get(f.seika.take(), &basic(USER, SECRET));
    }
}

#[tokio::test]
async fn seika_save2_posts_native_effects_without_probe_and_extracts_pcm() {
    let f = Fixture::with("assistantSeika", |c| {
        c["tts"]["options"]["assistantSeikaEffects"] =
            json!({"speed":1.1,"volume":0,"pitch":null,"intonation":null});
    })
    .await;
    f.listener(json!({"assistantSeikaCid":0,"rate":1.3,"pitch":1.2}))
        .await;
    for effects in [json!({"speed":1.1,"volume":0}), Value::Null] {
        if effects.is_null() {
            save(
                &f.app,
                |c| {
                    c["tts"]["options"]["assistantSeikaEffects"] =
                        json!({"speed":null,"volume":null,"pitch":null,"intonation":null})
                },
            )
            .await;
        }
        f.say("yukari", TEXT).await;
        assert_post(f.seika.take(), 0, TEXT, effects);
        let event = audio(&f.app);
        assert_eq!(
            STANDARD
                .decode(event["wavBase64"].as_str().unwrap())
                .unwrap(),
            f.wav
        );
        let registration = f
            .app
            .playback_registration(event["utteranceId"].as_str().unwrap())
            .await;
        assert_eq!(registration["durationMs"], 80);
        assert_eq!(registration["amplitudes"], json!([0, 255, 0, 255]));
        f.drain_wav().await;
    }
    f.no_requests();
}

#[tokio::test]
async fn seika_accepts_float32_wav_with_fact_chunk_and_drives_lipsync() {
    let f = Fixture::new("assistantSeika").await;
    let samples: Vec<f32> = (0..34_080)
        .map(|i| (0.2439_f64 * (i as f64 * std::f64::consts::TAU / 960.0).cos()) as f32)
        .collect();
    let wav = float32_wav(&samples);
    let raw = fast_comment_lib::tts::wav::wav_amplitudes(&wav).unwrap();
    assert_eq!(raw.into_iter().max(), Some(62));
    f.seika.reply(Reply::Body(StatusCode::OK, wav.clone()));
    f.say("yukari", TEXT).await;
    assert_post(f.seika.take(), 12, TEXT, json!({"speed":1.1,"volume":0}));
    let event = audio(&f.app);
    assert_eq!(
        STANDARD
            .decode(event["wavBase64"].as_str().unwrap())
            .unwrap(),
        wav
    );
    let registration = f
        .app
        .playback_registration(event["utteranceId"].as_str().unwrap())
        .await;
    assert_eq!(registration["durationMs"], 710);
    let amplitudes = registration["amplitudes"].as_array().unwrap();
    assert_eq!(amplitudes.len(), 36);
    assert_eq!(
        amplitudes.iter().map(|v| v.as_u64().unwrap()).max(),
        Some(166)
    );
    assert!(f.app.take_events("tts-speak").is_empty());
    playback(&f.app, &event, "playing", 20).await;
    let frames = f.app.take_events("mascot-frame");
    assert!(
        frames
            .iter()
            .any(|frame| frame["target"] == "mascot-yukari"
                && frame["payload"]["lipSync"].is_object())
    );
    playback(&f.app, &event, "ended", 710).await;
    f.drain_wav().await;
    assert!(f.app.take_events("tts-speak").is_empty());
    f.no_requests();
}

fn vox_speakers(calls: &[HttpCall]) -> Vec<u32> {
    calls
        .iter()
        .map(|call| {
            assert_eq!(call.method, Method::POST);
            assert!(call.authorization.is_none());
            let (path, query) = call.path.split_once('?').unwrap();
            assert!(matches!(path, "/audio_query" | "/synthesis"));
            url::form_urlencoded::parse(query.as_bytes())
                .find(|(name, _)| name == "speaker")
                .unwrap()
                .1
                .parse()
                .unwrap()
        })
        .collect()
}

#[tokio::test]
async fn seika_hybrid_routes_only_yukari_and_respects_aivis_variant() {
    for (engine, global_style) in [("voicevox", 8), ("aivisSpeech", 10101)] {
        let f = Fixture::with("voicevox", |cfg| {
            cfg["tts"]["options"]["voicevoxEngine"] = json!(engine);
            cfg["tts"]["options"]["voicevoxSpeaker"] = json!(global_style);
        })
        .await;
        f.listener(json!({"voicevoxSpeaker":33,"assistantSeikaCid":0}))
            .await;
        let before = f.app.disk_bytes().await;
        for character in CHARACTERS {
            f.say(character, TEXT).await;
            let output = audio(&f.app);
            assert_eq!(f.app.last_assignment().await, Some(character.to_owned()));
            if character == "yukari" {
                assert_post(f.seika.take(), 0, TEXT, json!({"speed":1.1,"volume":0}));
                assert!(f.vox.take().is_empty());
            } else {
                let calls = f.vox.take();
                assert_eq!(calls.len(), 2);
                assert!(calls[0].path.starts_with("/audio_query?"));
                assert!(calls[1].path.starts_with("/synthesis?"));
                assert_eq!(vox_speakers(&calls), [33, 33]);
                assert!(f.seika.take().is_empty());
            }
            assert_eq!(
                f.app
                    .playback_registration(output["utteranceId"].as_str().unwrap())
                    .await["character"],
                character
            );
            f.drain_wav().await;
        }
        f.listener(Value::Null).await;
        f.channel(json!({})).await;
        let changed_channel = f.app.disk_bytes().await;
        f.say("zundamon", TEXT).await;
        assert_eq!(
            vox_speakers(&f.vox.take()),
            if engine == "aivisSpeech" {
                [global_style, global_style]
            } else {
                [3, 3]
            }
        );
        let _ = audio(&f.app);
        f.drain_wav().await;
        f.listener(json!({"voicevoxSpeaker":33})).await;
        f.vox
            .reply(Reply::Body(StatusCode::BAD_REQUEST, Vec::new()));
        f.say("zundamon", TEXT).await;
        assert_eq!(
            vox_speakers(&f.vox.take()),
            [33, global_style, global_style]
        );
        assert!(f.seika.take().is_empty());
        let _ = audio(&f.app);
        assert_eq!(f.app.disk_bytes().await, changed_channel);
        assert_eq!(
            serde_json::from_slice::<Value>(&before).unwrap()["tts"],
            f.app.disk_config().await["tts"]
        );
        assert!(f.bouyomi.take().is_empty());
    }
}

#[tokio::test]
async fn seika_primary_routes_other_mascots_all_off_and_manual_test() {
    let f = Fixture::new("assistantSeika").await;
    f.channel(json!({})).await;
    for character in CHARACTERS {
        f.say(character, TEXT).await;
        assert_post(
            f.seika.take(),
            if character == "yukari" { 13 } else { 14 },
            TEXT,
            json!({"speed":1.1,"volume":0}),
        );
        let _ = audio(&f.app);
        f.drain_wav().await;
    }
    save(&f.app, |cfg| {
        for character in CHARACTERS {
            cfg["mascot"]["characters"][character]["enabled"] = json!(false);
        }
    })
    .await;
    f.app.admit(comment(CHANNEL, TEXT)).await;
    f.app.settle().await;
    assert_post(f.seika.take(), 14, TEXT, json!({"speed":1.1,"volume":0}));
    let _ = audio(&f.app);
    f.drain_wav().await;
    for character in CHARACTERS {
        ipc(
            &f.app,
            "mascot_set_enabled",
            json!({"character":character,"enabled":true}),
        )
        .await;
    }
    ipc(&f.app, "tts_speak_text", json!({"text":TEXT})).await;
    f.app.settle().await;
    assert_post(f.seika.take(), 14, TEXT, json!({"speed":1.1,"volume":0}));
    let manual = audio(&f.app);
    assert!(f
        .app
        .playback_registration(manual["utteranceId"].as_str().unwrap())
        .await["character"]
        .is_null());
    f.drain_wav().await;

    save(&f.app, |config| {
        config["tts"]["options"]["templates"]["system"] = json!("テンプレート {text}");
        config["tts"]["options"]["dictionary"] =
            json!([{"from":"読み上げ","to":"音声","regex":false}]);
    })
    .await;
    assert_eq!(
        ipc(&f.app, "test_tts", json!({})).await,
        "読み上げテストをキューに追加しました"
    );
    f.app.settle().await;
    assert_post(
        f.seika.take(),
        14,
        "音声テストです",
        json!({"speed":1.1,"volume":0}),
    );
    let test = audio(&f.app);
    assert!(f
        .app
        .playback_registration(test["utteranceId"].as_str().unwrap())
        .await["character"]
        .is_null());
    f.drain_wav().await;
    assert!(f.vox.take().is_empty());
    assert!(f.bouyomi.take().is_empty());
    save(&f.app, |cfg| cfg["tts"]["backend"] = json!("voicevox")).await;
    ipc(&f.app, "tts_speak_text", json!({"text":TEXT})).await;
    f.app.settle().await;
    assert_eq!(vox_speakers(&f.vox.take()), [8, 8]);
    assert!(f.seika.take().is_empty());
}

#[tokio::test]
async fn seika_webspeech_and_none_never_contact_seika() {
    for backend in ["webSpeech", "none"] {
        for only_yukari in [false, true] {
            let f = Fixture::with(backend, |cfg| {
                for character in CHARACTERS.iter().filter(|&&id| id != "yukari") {
                    cfg["mascot"]["characters"][*character]["enabled"] = json!(!only_yukari);
                }
            })
            .await;
            f.app.draw_index(if only_yukari { 0 } else { 3 });
            f.app.admit(comment(OTHER_CHANNEL, TEXT)).await;
            f.app.settle().await;
            if backend == "webSpeech" {
                assert_web(&f.app, TEXT, false);
            } else {
                assert!(f.app.take_events("tts-speak").is_empty());
                assert!(f.app.take_events("tts-audio").is_empty());
            }
            f.no_requests();
            assert_eq!(f.bouyomi.accepted_connections(), 0);
        }
    }
}

#[tokio::test]
async fn seika_voice_resolution_uses_listener_channel_yukari_then_global() {
    for backend in ["assistantSeika", "voicevox", "bouyomi"] {
        let f = Fixture::new(backend).await;
        let effects = json!({"speed":1.1,"volume":0});
        f.listener(json!({"assistantSeikaCid":0,"voicevoxSpeaker":33}))
            .await;
        f.say("yukari", "listener").await;
        assert_post(f.seika.take(), 0, "listener", effects.clone());
        let _ = audio(&f.app);
        f.drain_wav().await;
        f.listener(json!({"voicevoxSpeaker":33})).await;
        f.app.hold_worker();
        f.enqueue("yukari", "admitted-before-channel-edit").await;
        f.channel(json!({"assistantSeikaCid":15,"voicevoxSpeaker":7}))
            .await;
        f.app.release_worker();
        f.app.settle().await;
        assert_post(
            f.seika.take(),
            12,
            "admitted-before-channel-edit",
            effects.clone(),
        );
        let _ = audio(&f.app);
        f.drain_wav().await;
        f.say("yukari", "edited-channel").await;
        assert_post(f.seika.take(), 15, "edited-channel", effects.clone());
        let _ = audio(&f.app);
        f.drain_wav().await;
        f.channel(json!({"voicevoxSpeaker":7})).await;
        f.say("yukari", "character").await;
        assert_post(f.seika.take(), 13, "character", effects.clone());
        let _ = audio(&f.app);
        f.drain_wav().await;
        if backend == "assistantSeika" {
            for id in CHARACTERS.iter().filter(|&&id| id != "yukari") {
                f.say(id, "other-character").await;
                assert_post(f.seika.take(), 14, "other-character", effects.clone());
                assert_eq!(f.app.last_assignment().await.as_deref(), Some(*id));
                let _ = audio(&f.app);
                f.drain_wav().await;
            }
        }
        save(&f.app, |cfg| {
            cfg["mascot"]["characters"]["yukari"]["assistantSeikaCid"] = Value::Null
        })
        .await;
        f.say("yukari", "global").await;
        assert_post(f.seika.take(), 14, "global", effects);
        assert_eq!(f.app.last_assignment().await.as_deref(), Some("yukari"));
        f.no_requests();
    }
}

#[tokio::test]
async fn seika_filters_gate_jobs_before_network_and_purge_channel_off() {
    for backend in ["assistantSeika", "bouyomi"] {
        for gate in [
            "mute", "skip", "parent", "channel", "exclude", "kind", "empty", "expiry",
        ] {
            let f = Fixture::with(backend, |cfg| match gate {
                "parent" => cfg["tts"]["enabled"] = json!(false),
                "channel" => cfg["channels"][0]["overrides"]["ttsEnabled"] = json!(false),
                "exclude" => cfg["tts"]["options"]["excludeUsers"] = json!(["閲覧者"]),
                "kind" => cfg["tts"]["options"]["readKinds"]["normal"] = json!(false),
                "empty" => cfg["tts"]["options"]["templates"]["normal"] = json!("  "),
                "expiry" => cfg["tts"]["options"]["queue"]["maxWaitSec"] = json!(1),
                _ => {}
            })
            .await;
            if gate == "mute" {
                f.app
                    .set_listener_muted("youtube", "viewer", true)
                    .await
                    .unwrap();
            }
            if gate == "expiry" {
                f.app.hold_worker();
            }
            let mut input = comment(CHANNEL, TEXT);
            if gate == "skip" {
                input["skip_tts"] = json!(true);
            }
            f.app.draw_index(3);
            f.app.admit(input).await;
            if gate == "expiry" {
                f.app.advance(Duration::from_secs(2)).await;
                f.app.release_worker();
            }
            f.app.settle().await;
            f.no_requests();
            assert_eq!(f.app.take_events("tts-audio"), [], "{gate}");
            assert_eq!(f.app.take_events("tts-speak"), [], "{gate}");
        }
        let f = Fixture::new(backend).await;
        f.app.hold_worker();
        f.enqueue("yukari", "purge-this-channel").await;
        f.app
            .admit(comment(OTHER_CHANNEL, "keep-other-channel"))
            .await;
        let state = get(&f.app).await;
        ipc(
            &f.app,
            "set_channel_overrides",
            json!({
                "key":CHANNEL,"baseRevision":state["revision"],"overrides":{"ttsEnabled":false}
            }),
        )
        .await;
        f.app.release_worker();
        f.app.settle().await;
        assert_post(
            f.seika.take(),
            13,
            "keep-other-channel",
            json!({"speed":1.1,"volume":0}),
        );
        assert!(f.bouyomi.take().is_empty());
        let _ = audio(&f.app);
        f.app
            .admit(comment(OTHER_CHANNEL, "source-still-running"))
            .await;
        f.drain_wav().await;
        assert_post(
            f.seika.take(),
            13,
            "source-still-running",
            json!({"speed":1.1,"volume":0}),
        );
    }
}

async fn fallback_voice(f: &Fixture) {
    f.listener(json!({"webSpeechVoice":"listener-voice","rate":1.2,"pitch":0.9}))
        .await;
}

fn notice(app: &AppHarness, engine: &str, code: &str) -> String {
    let events = app.take_events("tts-notice");
    assert_eq!(events.len(), 1, "{events:?}");
    let payload = &events[0]["payload"];
    assert_eq!(payload["backend"], engine);
    assert_eq!(payload["code"], code);
    let message = payload["message"].as_str().unwrap();
    assert!(!message.trim().is_empty());
    message.to_owned()
}

#[tokio::test]
async fn seika_missing_cid_or_password_falls_back_without_sending_http() {
    for backend in ["assistantSeika", "voicevox", "bouyomi"] {
        for (case, code) in [
            ("all-missing", "missingCid"),
            ("password-and-cid-missing", "missingCredentials"),
            ("password", "missingCredentials"),
            ("different-origin", "missingCredentials"),
            ("invalid-url-without-password-or-cid", "invalidInput"),
            ("invalid-username-without-password-or-cid", "invalidInput"),
        ] {
            let f = Fixture::with(backend, |cfg| {
                cfg["tts"]["options"]["dictionary"] =
                    json!([{"from":"本文","to":"変換後","regex":false}]);
                if !matches!(case, "password" | "different-origin") {
                    cfg["tts"]["options"]["assistantSeikaCid"] = Value::Null;
                    cfg["mascot"]["characters"]["yukari"]["assistantSeikaCid"] = Value::Null;
                    cfg["channels"][0]["overrides"]["ttsVoice"]["assistantSeikaCid"] = Value::Null;
                }
                if case != "all-missing" && case != "different-origin" {
                    cfg["credentials"]["assistantSeikaPassword"] = json!("");
                }
            })
            .await;
            fallback_voice(&f).await;
            let other = FakeHttp::start(f.wav.clone()).await;
            if case == "different-origin" {
                preview(
                    &f.app,
                    &get(&f.app).await,
                    1,
                    json!({"tts":{"options":{"assistantSeikaUrl":other.url}}}),
                )
                .await
                .unwrap();
            }
            if case.starts_with("invalid-") {
                let (url, name) = if case.starts_with("invalid-url") {
                    ("http://example.com:7180", USER)
                } else {
                    (f.seika.url.as_str(), "forbidden:user")
                };
                f.app.inject_unvalidated_seika(url, name);
            }
            f.say("yukari", TEXT).await;
            assert_web(&f.app, "受け入れテストの変換後", true);
            assert_eq!(f.app.last_assignment().await.as_deref(), Some("yukari"));
            let warning = notice(&f.app, "assistantSeika", code);
            assert!(!warning.contains(TEXT));
            assert!(other.take().is_empty());
            f.no_requests();
        }
    }
}

#[tokio::test]
async fn seika_http_errors_are_typed_redacted_and_only_transient_posts_retry_once() {
    let mut fixed = std::collections::BTreeMap::new();
    for backend in ["assistantSeika", "voicevox", "bouyomi"] {
        for (status, get_code, post_code) in [
            (Some(401), "authFailed", "authFailed"),
            (Some(403), "authFailed", "authFailed"),
            (Some(404), "apiNotFound", "speakerNotFound"),
            (Some(302), "badStatus", "badStatus"),
            (Some(408), "badStatus", "badStatus"),
            (Some(500), "badStatus", "badStatus"),
            (Some(502), "badStatus", "badStatus"),
            (Some(503), "badStatus", "badStatus"),
            (None, "unavailable", "unavailable"),
        ] {
            let f = Fixture::new(backend).await;
            fallback_voice(&f).await;
            f.listener(json!({"assistantSeikaCid":0,"webSpeechVoice":"listener-voice","rate":1.2,"pitch":0.9})).await;
            let reflected = format!(
                "{SECRET} {} {} {TEXT} body-only-{backend}-{status:?}",
                basic(USER, SECRET),
                f.seika.url
            );
            let failure = || match status {
                Some(status) => Reply::Body(
                    StatusCode::from_u16(status).unwrap(),
                    reflected.as_bytes().to_vec(),
                ),
                None => Reply::Disconnect,
            };
            f.seika.reply(failure());
            let error = probe(&f.app, &f.seika.url, USER, None).await.unwrap_err();
            assert_error(&error, get_code);
            assert_redacted(&error, &f.seika.url, TEXT);
            assert!(!error.to_string().contains("body-only-"));
            assert_get(f.seika.take(), &basic(USER, SECRET));
            assert!(f.app.take_events("tts-notice").is_empty());
            let retry = matches!(status, Some(408 | 500 | 503));
            f.seika.reply(failure());
            if retry {
                f.seika.reply(failure());
            }
            f.say("yukari", TEXT).await;
            let effects = json!({"speed":1.1,"volume":0});
            if retry {
                assert_retried_post(f.seika.take(), 0, TEXT, effects);
            } else {
                assert_post(f.seika.take(), 0, TEXT, effects);
            }
            assert_web(&f.app, TEXT, true);
            let warning = notice(&f.app, "assistantSeika", post_code);
            assert_redacted(&json!(warning), &f.seika.url, TEXT);
            assert!(!warning.contains("body-only-"));
            assert_eq!(
                fixed.entry(post_code).or_insert_with(|| warning.clone()),
                &warning
            );
            let logs = json!(f.app.take_logs());
            assert_redacted(&logs, &f.seika.url, TEXT);
            assert!(!logs.to_string().contains("body-only-"));
            assert!(f.vox.take().is_empty());
            assert!(f.bouyomi.take().is_empty());
        }
    }
}

#[tokio::test]
async fn transient_save2_replays_the_same_request_and_plays_one_wav() {
    for status in [408, 500, 503] {
        let f = Fixture::new("assistantSeika").await;
        f.seika.reply(Reply::Body(
            StatusCode::from_u16(status).unwrap(),
            b"body-only-error".to_vec(),
        ));
        f.seika.reply(Reply::Body(StatusCode::OK, f.wav.clone()));
        f.say("yukari", TEXT).await;
        assert_retried_post(f.seika.take(), 12, TEXT, json!({"speed":1.1,"volume":0}));
        assert_eq!(audio(&f.app)["wavBase64"], STANDARD.encode(&f.wav));
        assert!(f.app.take_events("tts-notice").is_empty());
        assert!(f.app.take_events("tts-speak").is_empty());
        assert!(!f.app.take_logs().join("").contains("body-only-error"));
        f.no_requests();
    }
}

#[tokio::test]
async fn save2_retry_reports_the_final_auth_error() {
    for status in [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN] {
        let f = Fixture::new("assistantSeika").await;
        f.seika
            .reply(Reply::Body(StatusCode::SERVICE_UNAVAILABLE, Vec::new()));
        f.seika.reply(Reply::Body(status, Vec::new()));
        f.say("yukari", TEXT).await;
        assert_retried_post(f.seika.take(), 12, TEXT, json!({"speed":1.1,"volume":0}));
        assert_web(&f.app, TEXT, false);
        notice(&f.app, "assistantSeika", "authFailed");
    }
}

#[tokio::test]
async fn seika_response_deadlines_caps_and_invalid_wav_fall_back() {
    let f = Fixture::new("assistantSeika").await;
    let limits = f.app.seika_limits();
    assert_eq!(limits.connect, Duration::from_secs(2));
    assert_eq!(limits.list, Duration::from_secs(5));
    assert_eq!(limits.synthesis, Duration::from_secs(15));
    assert_eq!(limits.list_bytes, 256 * 1024);
    assert_eq!(limits.synthesis_bytes, 16 * 1024 * 1024);
    f.app
        .inject_seika_connect_delay(Duration::from_millis(2001));
    assert_error(
        &probe(&f.app, &f.seika.url, USER, None).await.unwrap_err(),
        "timeout",
    );
    assert!(f.seika.take().is_empty());

    for (response, code) in [
        (Reply::DelayHeaders(Arc::new(Semaphore::new(0))), "timeout"),
        (
            Reply::DelayBody(b"[".to_vec(), Arc::new(Semaphore::new(0))),
            "timeout",
        ),
        (
            Reply::Body(StatusCode::OK, vec![b'x'; 256 * 1024 + 1]),
            "responseTooLarge",
        ),
        (Reply::Chunked(256 * 1024 + 1), "responseTooLarge"),
    ] {
        f.seika.reply(response);
        assert_error(
            &probe(&f.app, &f.seika.url, USER, None).await.unwrap_err(),
            code,
        );
        assert_get(f.seika.take(), &basic(USER, SECRET));
    }
    let mut extensible = f.wav.clone();
    extensible[20..22].copy_from_slice(&0xfffeu16.to_le_bytes());
    let mut float = f.wav.clone();
    float[20..22].copy_from_slice(&3u16.to_le_bytes());
    let mut wrong_align = f.wav.clone();
    wrong_align[32..34].copy_from_slice(&4u16.to_le_bytes());
    for (reply, code) in [
        (Reply::DelayHeaders(Arc::new(Semaphore::new(0))), "timeout"),
        (
            Reply::DelayBody(f.wav[..16].to_vec(), Arc::new(Semaphore::new(0))),
            "timeout",
        ),
        (
            Reply::Body(StatusCode::OK, vec![b'x'; 16 * 1024 * 1024 + 1]),
            "responseTooLarge",
        ),
        (Reply::Chunked(16 * 1024 * 1024 + 1), "responseTooLarge"),
        (
            Reply::Body(StatusCode::OK, b"<html>successful proxy</html>".to_vec()),
            "invalidWav",
        ),
        (
            Reply::Body(StatusCode::OK, f.wav[..f.wav.len() - 1].to_vec()),
            "invalidWav",
        ),
        (Reply::Body(StatusCode::OK, pcm(&[])), "invalidWav"),
        (Reply::Body(StatusCode::OK, extensible), "invalidWav"),
        (Reply::Body(StatusCode::OK, float.clone()), "invalidWav"),
        (Reply::Body(StatusCode::OK, wrong_align), "invalidWav"),
    ] {
        f.app.advance(Duration::from_secs(31)).await;
        f.seika.reply(reply);
        f.say("yukari", TEXT).await;
        assert_post(f.seika.take(), 12, TEXT, json!({"speed":1.1,"volume":0}));
        assert_web(&f.app, TEXT, false);
        assert_eq!(f.app.playback_registration_count().await, 0, "{code}");
        let _ = notice(&f.app, "assistantSeika", code);
    }
    save(&f.app, |cfg| cfg["tts"]["backend"] = json!("voicevox")).await;
    f.vox.json(json!({"speedScale":1.0}));
    f.vox.reply(Reply::Body(StatusCode::OK, float.clone()));
    f.say("zundamon", TEXT).await;
    assert_eq!(
        STANDARD
            .decode(audio(&f.app)["wavBase64"].as_str().unwrap())
            .unwrap(),
        float
    );
    assert!(f.seika.take().is_empty());
}

#[tokio::test]
async fn seika_notice_throttle_is_independent_and_preserves_assignments() {
    let f = Fixture::with("assistantSeika", |cfg| {
        cfg["mascot"]["repeatMode"] = json!("avoidConsecutive");
        for id in ["tsumugi", "no7", "zunko", "mochiko", "hau"] {
            cfg["mascot"]["characters"][id]["enabled"] = json!(false);
        }
    })
    .await;
    // Keep the port bound without listening so other fixtures cannot claim it.
    let disconnected = tokio::net::TcpSocket::new_v4().unwrap();
    disconnected.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let closed_port = disconnected.local_addr().unwrap().port();
    let alternate = FakeHttp::start(f.wav.clone()).await;
    for (time, backend, character) in [
        (0, "assistantSeika", "yukari"),
        (1, "bouyomi", "metan"),
        (2, "voicevox", "zundamon"),
        (29, "assistantSeika", "metan"),
        (30, "assistantSeika", "yukari"),
        (31, "assistantSeika", "zundamon"),
    ] {
        f.app.set_time(Duration::from_secs(time)).await;
        let state = get(&f.app).await;
        let mut cfg = state["config"].clone();
        cfg["tts"]["backend"] = json!(backend);
        cfg["tts"]["options"]["bouyomiPort"] = json!(closed_port);
        if time >= 29 {
            cfg["tts"]["options"]["assistantSeikaUrl"] = json!(alternate.url);
        }
        ipc(
            &f.app,
            "update_config",
            json!({
                "newConfig":cfg,"baseRevision":state["revision"],"assistantSeikaPassword":SECRET
            }),
        )
        .await;
        if time == 2 {
            f.vox
                .reply(Reply::Body(StatusCode::INTERNAL_SERVER_ERROR, Vec::new()));
        } else if time != 1 {
            let server = if time >= 29 { &alternate } else { &f.seika };
            server.fail_save2_twice();
        }
        f.app.draw_index(match time {
            0 => 2,
            30 => 1,
            _ => 0,
        });
        f.app.admit(comment(CHANNEL, TEXT)).await;
        f.app.settle().await;
        assert_eq!(f.app.last_assignment().await.as_deref(), Some(character));
        assert_web(&f.app, TEXT, false);
        let notifications = f.app.take_events("tts-notice");
        match time {
            0 | 31 => {
                assert_eq!(notifications.len(), 1);
                assert_eq!(notifications[0]["payload"]["backend"], "assistantSeika");
                assert_eq!(notifications[0]["payload"]["code"], "badStatus");
            }
            1 | 2 => {
                assert_eq!(notifications.len(), 1);
                assert_eq!(notifications[0]["payload"]["backend"], backend);
            }
            _ => assert_eq!(notifications, []),
        }
        if time == 0 {
            let release = f.seika.hold(f.wav.clone());
            f.app.draw_index(0);
            f.app
                .admit(comment(CHANNEL, "cancelled after assignment"))
                .await;
            release.entered().await;
            assert_eq!(f.app.last_assignment().await.as_deref(), Some("zundamon"));
            f.app.clear_tts().await;
            release.release();
            f.app.settle().await;
            assert_eq!(f.app.last_assignment().await.as_deref(), Some("zundamon"));
            assert!(f.app.take_events("tts-audio").is_empty());
            for character in ["zundamon", "metan", "yukari"] {
                ipc(
                    &f.app,
                    "mascot_set_enabled",
                    json!({"character":character,"enabled":false}),
                )
                .await;
            }
            assert_eq!(f.app.last_assignment().await.as_deref(), Some("zundamon"));
            for character in ["zundamon", "metan", "yukari"] {
                ipc(
                    &f.app,
                    "mascot_set_enabled",
                    json!({"character":character,"enabled":true}),
                )
                .await;
            }
        }
    }
    assert_eq!(alternate.take().len(), 6);
}

pub(super) fn reactions(app: &AppHarness) -> Vec<(String, Value)> {
    app.take_events("mascot-frame")
        .into_iter()
        .flat_map(|event| {
            let target = event["target"].as_str().unwrap().to_owned();
            event["payload"]["reactions"]
                .as_array()
                .unwrap()
                .clone()
                .into_iter()
                .map(move |reaction| (target.clone(), reaction))
        })
        .collect()
}

#[tokio::test]
async fn seika_bouyomi_hybrid_routes_only_yukari_to_seika() {
    let f = Fixture::new("bouyomi").await;
    let before = f.app.disk_bytes().await;
    for id in CHARACTERS {
        f.say(id, TEXT).await;
        assert_eq!(f.app.last_assignment().await.as_deref(), Some(id));
        if id == "yukari" {
            assert_post(f.seika.take(), 12, TEXT, json!({"speed":1.1,"volume":0}));
            assert!(f.bouyomi.take().is_empty());
            let event = audio(&f.app);
            playback(&f.app, &event, "playing", 20).await;
            let frames = f.app.take_events("mascot-frame");
            assert!(frames.iter().any(|frame| frame["target"] == "mascot-yukari"
                && frame["payload"]["lipSync"].is_object()));
            assert!(frames
                .iter()
                .filter(|frame| frame["payload"]["lipSync"].is_object())
                .all(|frame| frame["target"] == "mascot-yukari"));
            playback(&f.app, &event, "ended", 80).await;
            f.drain_wav().await;
        } else {
            assert_talk(f.bouyomi.take(), 3, TEXT);
            assert!(f.seika.take().is_empty());
            assert!(f.app.take_events("tts-audio").is_empty());
        }
    }
    assert_eq!(f.app.disk_bytes().await, before);
    for id in CHARACTERS {
        ipc(
            &f.app,
            "mascot_set_enabled",
            json!({"character":id,"enabled":false}),
        )
        .await;
    }
    let off = f.app.disk_bytes().await;
    f.app.admit(comment(CHANNEL, "担当なし")).await;
    f.app.settle().await;
    assert_talk(f.bouyomi.take(), 3, "担当なし");
    assert!(f.app.take_events("tts-audio").is_empty());
    assert!(f.seika.take().is_empty());
    assert_eq!(f.app.disk_bytes().await, off);
    ipc(
        &f.app,
        "mascot_set_enabled",
        json!({"character":"yukari","enabled":true}),
    )
    .await;
    let enabled = f.app.disk_bytes().await;
    ipc(&f.app, "tts_speak_text", json!({"text":"手動の読み上げ"})).await;
    f.app.settle().await;
    assert_talk(f.bouyomi.take(), 1, "手動の読み上げ");
    assert!(f.app.take_events("tts-audio").is_empty());
    assert_eq!(f.app.disk_bytes().await, enabled);
    f.no_requests();
}

#[tokio::test]
async fn seika_bouyomi_hybrid_keeps_voice_namespaces_independent() {
    let f = Fixture::with("bouyomi", |cfg| {
        cfg["tts"]["options"]["autoSpeed"] =
            json!({"enabled":true,"queueThreshold":0,"lengthThreshold":1});
    })
    .await;
    let effects = json!({"speed":1.1,"volume":0});
    f.listener(json!({"bouyomiVoice":5,"assistantSeikaCid":0,"rate":1.7,"pitch":1.3}))
        .await;
    for (step, cid, voice) in [(0, 0, 5), (1, 12, 3), (2, 13, 1), (3, 14, 1)] {
        match step {
            1 => {
                f.listener(json!({"rate":1.7,"pitch":1.3})).await;
            }
            2 => f.channel(json!({"voicevoxSpeaker":7})).await,
            3 => {
                save(&f.app, |cfg| {
                    cfg["mascot"]["characters"]["yukari"]["assistantSeikaCid"] = Value::Null
                })
                .await;
            }
            _ => {}
        }
        f.say("yukari", TEXT).await;
        assert_post(f.seika.take(), cid, TEXT, effects.clone());
        assert!(f.bouyomi.take().is_empty());
        let _ = audio(&f.app);
        f.drain_wav().await;
        f.say("zundamon", TEXT).await;
        assert_talk(f.bouyomi.take(), voice, TEXT);
        assert!(f.seika.take().is_empty());
        assert!(f.app.take_events("tts-audio").is_empty());
        assert!(f.vox.take().is_empty());
    }
}

#[tokio::test]
async fn seika_bouyomi_hybrid_failure_falls_back_to_web_speech_not_bouyomi() {
    for case in [
        "500",
        "disconnect",
        "invalid-wav",
        "missing",
        "bouyomi-refused",
    ] {
        let disconnected = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = disconnected.local_addr().unwrap().port();
        drop(disconnected);
        let f = Fixture::with("bouyomi", |cfg| {
            if case == "missing" {
                cfg["credentials"]["assistantSeikaPassword"] = json!("");
            }
            if case == "bouyomi-refused" {
                cfg["tts"]["options"]["bouyomiPort"] = json!(port);
            }
        })
        .await;
        fallback_voice(&f).await;
        let warning = match case {
            "500" => {
                f.seika.fail_save2_twice();
                "badStatus"
            }
            "disconnect" => {
                f.seika.reply(Reply::Disconnect);
                "unavailable"
            }
            "invalid-wav" => {
                f.seika
                    .reply(Reply::Body(StatusCode::OK, b"not PCM".to_vec()));
                "invalidWav"
            }
            "missing" => "missingCredentials",
            "bouyomi-refused" => {
                f.say("metan", TEXT).await;
                assert_web(&f.app, TEXT, true);
                let notices = f.app.take_events("tts-notice");
                assert_eq!(notices.len(), 1);
                assert_eq!(notices[0]["payload"]["backend"], "bouyomi");
                assert_eq!(f.app.last_assignment().await.as_deref(), Some("metan"));
                f.no_requests();
                continue;
            }
            _ => unreachable!(),
        };
        f.say("yukari", TEXT).await;
        assert_web(&f.app, TEXT, true);
        assert_eq!(f.app.last_assignment().await.as_deref(), Some("yukari"));
        let _ = notice(&f.app, "assistantSeika", warning);
        if case == "missing" {
            assert!(f.seika.take().is_empty());
        } else if case == "500" {
            assert_retried_post(f.seika.take(), 12, TEXT, json!({"speed":1.1,"volume":0}));
        } else {
            assert_post(f.seika.take(), 12, TEXT, json!({"speed":1.1,"volume":0}));
        }
        assert!(f.bouyomi.take().is_empty());
        f.say("zundamon", "続く担当").await;
        assert_talk(f.bouyomi.take(), 3, "続く担当");
        f.no_requests();
    }
}

#[tokio::test]
async fn seika_bouyomi_hybrid_test_and_pause_use_bouyomi_paths() {
    let f = Fixture::with("bouyomi", |cfg| {
        for id in CHARACTERS.iter().filter(|&&id| id != "yukari") {
            cfg["mascot"]["characters"][*id]["enabled"] = json!(false);
        }
    })
    .await;
    let queue = f.app.queue_snapshot().await;
    let result = ipc(&f.app, "test_tts", json!({})).await;
    f.app.settle().await;
    assert_eq!(result, "棒読みちゃんにテスト送信しました");
    assert_talk(f.bouyomi.take(), 1, "読み上げテストです");
    assert_eq!(f.app.queue_snapshot().await, queue);
    assert!(f.seika.take().is_empty());

    let release = f.seika.hold(f.wav.clone());
    f.app.draw_index(0);
    f.app.admit(comment(CHANNEL, TEXT)).await;
    release.entered().await;
    assert_post(f.seika.take(), 12, TEXT, json!({"speed":1.1,"volume":0}));
    ipc(&f.app, "set_tts_paused", json!({"paused":true})).await;
    f.app.settle_io().await;
    assert_eq!(
        f.bouyomi
            .take()
            .into_iter()
            .map(|packet| packet.command)
            .collect::<Vec<_>>(),
        [0x0010, 0x0040]
    );
    ipc(&f.app, "set_tts_paused", json!({"paused":false})).await;
    f.app.settle_io().await;
    assert_eq!(
        f.bouyomi
            .take()
            .into_iter()
            .map(|packet| packet.command)
            .collect::<Vec<_>>(),
        [0x0020]
    );
    release.release();
    f.app.settle().await;
    assert!(f.app.take_events("tts-audio").is_empty());
    assert!(f.app.take_events("mascot-frame").is_empty());
    assert_eq!(f.app.playback_registration_count().await, 0);
}

#[tokio::test]
async fn seika_bouyomi_hybrid_waits_for_wav_before_bouyomi_send() {
    for action in ["deadline", "skip", "clear"] {
        let f = Fixture::new("bouyomi").await;
        f.say("yukari", "wav first").await;
        let wav = audio(&f.app);
        assert_post(
            f.seika.take(),
            12,
            "wav first",
            json!({"speed":1.1,"volume":0}),
        );
        let until = f
            .app
            .play_until()
            .await
            .expect("WAV should establish playback gate");
        let now = f.app.time();
        assert!(until >= now + Duration::from_millis(80));
        f.enqueue("zundamon", "Talk after WAV").await;
        f.app.settle_io().await;
        assert!(f.bouyomi.take().is_empty());
        match action {
            "deadline" => {
                f.app.set_time(until - Duration::from_millis(1)).await;
                f.app.settle_io().await;
                assert!(f.bouyomi.take().is_empty());
                f.app.set_time(until).await;
                f.app.settle().await;
                assert_talk(f.bouyomi.take(), 3, "Talk after WAV");
            }
            "skip" => {
                f.app.skip_tts(&wav["utteranceId"]).await;
                f.app.settle_io().await;
                assert!(f.app.time() < until);
                assert_talk(f.bouyomi.take(), 3, "Talk after WAV");
            }
            "clear" => {
                f.app.clear_tts().await;
                f.app.set_time(until + Duration::from_millis(1)).await;
                f.app.settle().await;
                assert!(f.bouyomi.take().is_empty());
            }
            _ => unreachable!(),
        }
    }
    let f = Fixture::with("bouyomi", |cfg| {
        cfg["mascot"]["characters"]["yukari"]["enabled"] = json!(false)
    })
    .await;
    let instant = f.app.time();
    f.enqueue("zundamon", "pure first").await;
    f.enqueue("metan", "pure second").await;
    f.app.settle().await;
    let packets = f.bouyomi.take();
    assert_eq!(
        packets
            .iter()
            .map(|packet| packet.text.as_slice())
            .collect::<Vec<_>>(),
        [b"pure first".as_slice(), b"pure second".as_slice()]
    );
    assert!(packets.iter().all(|packet| packet.command == 1));
    assert_eq!(f.app.time(), instant);
    assert!(f.app.play_until().await.is_none());
    assert!(f.seika.take().is_empty());
    ipc(
        &f.app,
        "mascot_set_enabled",
        json!({"character":"yukari","enabled":true}),
    )
    .await;
    f.say("zundamon", "reverse-first").await;
    f.say("yukari", "reverse-second").await;
    assert_eq!(f.app.time(), instant);
    assert_talk(f.bouyomi.take(), 3, "reverse-first");
    assert_post(
        f.seika.take(),
        12,
        "reverse-second",
        json!({"speed":1.1,"volume":0}),
    );
    let _ = audio(&f.app);
}

#[tokio::test]
async fn seika_bouyomi_hybrid_reactions_follow_output_kind() {
    let f = Fixture::new("bouyomi").await;
    f.say("zundamon", "Talk").await;
    f.app.advance(Duration::from_millis(16)).await;
    let frames = f.app.take_events("mascot-frame");
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0]["target"], "mascot-zundamon");
    assert_eq!(
        frames[0]["payload"]["reactions"].as_array().unwrap().len(),
        1
    );
    assert!(frames[0]["payload"].get("lipSync").is_none());
    assert_talk(f.bouyomi.take(), 3, "Talk");
    f.say("yukari", "PCM").await;
    let event = audio(&f.app);
    assert!(reactions(&f.app).is_empty());
    playback(&f.app, &event, "waiting", 0).await;
    assert!(reactions(&f.app).is_empty());
    playback(&f.app, &event, "playing", 20).await;
    assert_eq!(
        reactions(&f.app)
            .iter()
            .map(|(target, _)| target.as_str())
            .collect::<Vec<_>>(),
        ["mascot-yukari"]
    );
    playback(&f.app, &event, "playing", 40).await;
    assert!(reactions(&f.app).is_empty());
    playback(&f.app, &event, "ended", 80).await;
    f.drain_wav().await;
    f.seika.fail_save2_twice();
    let delivery = f.app.hold_web_speech_delivery();
    f.enqueue("yukari", "Fallback").await;
    delivery.wait_until_entered().await;
    assert!(reactions(&f.app).is_empty());
    delivery.release();
    f.app.settle().await;
    assert_web(&f.app, "Fallback", false);
    f.app.advance(Duration::from_millis(16)).await;
    assert_eq!(
        reactions(&f.app)
            .iter()
            .map(|(target, _)| target.as_str())
            .collect::<Vec<_>>(),
        ["mascot-yukari"]
    );
    f.app.advance(Duration::from_millis(16)).await;
    assert!(reactions(&f.app).is_empty());
    assert!(f.bouyomi.take().is_empty());
}

#[tokio::test]
async fn listener_voice_roundtrips_seika_cid_independently() {
    let f = Fixture::new("bouyomi").await;
    f.app
        .seed_listener(
            "youtube",
            "viewer",
            json!({"ttsMuted":true,"ttsVoice":{"rate":1.2,"pitch":0.8}}),
        )
        .await;
    for voice in [
        json!({"assistantSeikaCid":0}),
        json!({"bouyomiVoice":5}),
        json!({"assistantSeikaCid":0,"bouyomiVoice":5}),
        Value::Null,
    ] {
        let updated = f.listener(voice.clone()).await;
        f.app.flush_listeners().await.unwrap();
        let from_disk = AppHarness::open(f._dir.path())
            .await
            .unwrap()
            .listener("youtube", "viewer")
            .await;
        for record in [&updated, &from_disk] {
            assert_eq!(
                record["ttsVoice"]["assistantSeikaCid"],
                voice["assistantSeikaCid"]
            );
            assert_eq!(record["ttsVoice"]["bouyomiVoice"], voice["bouyomiVoice"]);
            assert!((record["ttsVoice"]["rate"].as_f64().unwrap() - 1.2).abs() < 1e-6);
            assert!((record["ttsVoice"]["pitch"].as_f64().unwrap() - 0.8).abs() < 1e-6);
            assert_eq!(record["ttsMuted"], true);
        }
        let events = f.app.take_events("listener-updated");
        assert!(events
            .iter()
            .any(|event| event["payload"]["ttsVoice"] == updated["ttsVoice"]));
    }
}
