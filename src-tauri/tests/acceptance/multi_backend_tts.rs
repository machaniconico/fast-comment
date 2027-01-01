//! S7 acceptance contract. Fable Part A of the approved R3 SPEC takes precedence.
//! Drive IPC and admission through AppHarness. Observe fake engines on loopback,
//! frontend events, the controlled clock, and the real on-disk config/ZIP.
use super::assistant_seika::{audio, comment, config, get, ipc, load, pcm, save, CHARACTERS};
use axum::{
    body::{to_bytes, Body},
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
    io::{Cursor, Read},
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{io::AsyncReadExt, net::TcpListener, task::JoinHandle};

const DEFAULT_CHANNEL: &str = "youtube:other-channel";
const OVERRIDE_CHANNEL: &str = "youtube:test-channel";
const TEXT: &str = "確認します";
const ENGINES: [&str; 4] = ["voicevox", "bouyomi", "assistantSeika", "webSpeech"];
const ACCEPTED: &str = "読み上げテストをキューに追加しました";
const FULL: &str = "読み上げテストを追加できませんでした";
const WAV_MS: u64 = 120;

#[derive(Debug)]
struct HttpCall {
    method: Method,
    uri: axum::http::Uri,
    body: Vec<u8>,
}

#[derive(Clone)]
struct HttpState {
    calls: Arc<Mutex<Vec<HttpCall>>>,
    failures: Arc<Mutex<VecDeque<StatusCode>>>,
    wav: Arc<Vec<u8>>,
}

async fn engine_request(State(state): State<HttpState>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path().to_owned();
    let body = to_bytes(body, 1024 * 1024).await.unwrap().to_vec();
    state.calls.lock().unwrap().push(HttpCall {
        method: parts.method,
        uri: parts.uri,
        body,
    });
    let failure = state.failures.lock().unwrap().pop_front();
    let (status, content_type, body) = match (failure, path.as_str()) {
        (Some(status), _) => (status, "text/plain", Vec::new()),
        (None, "/audio_query") => (StatusCode::OK, "application/json", b"{}".to_vec()),
        (None, "/version") => (StatusCode::OK, "application/json", br#""1.0.0""#.to_vec()),
        (None, "/speakers" | "/AVATOR2") => (StatusCode::OK, "application/json", b"[]".to_vec()),
        (None, _) => (StatusCode::OK, "audio/wav", state.wav.to_vec()),
    };
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(body))
        .unwrap()
}

struct HttpEngine {
    url: String,
    state: HttpState,
    task: JoinHandle<()>,
}

impl HttpEngine {
    async fn start(peak: i16) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = HttpState {
            calls: Default::default(),
            failures: Default::default(),
            wav: Arc::new(pcm(&[peak; (WAV_MS / 20) as usize])),
        };
        let router = Router::new()
            .fallback(engine_request)
            .with_state(state.clone());
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self { url, state, task }
    }

    fn take(&self) -> Vec<HttpCall> {
        std::mem::take(&mut *self.state.calls.lock().unwrap())
    }

    fn fail_next(&self, status: StatusCode) {
        self.state.failures.lock().unwrap().push_back(status);
    }
}

impl Drop for HttpEngine {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Debug, PartialEq)]
enum Packet {
    Control(u16),
    Talk(i16, String),
}

#[derive(Default)]
struct TcpRecords {
    connections: usize,
    packets: Vec<Packet>,
}

struct Bouyomi {
    port: u16,
    records: Arc<Mutex<TcpRecords>>,
    task: JoinHandle<()>,
}

impl Bouyomi {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let records = Arc::new(Mutex::new(TcpRecords::default()));
        let log = records.clone();
        let task = tokio::spawn(async move {
            let mut readers = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    result = listener.accept() => {
                        let (mut stream, _) = result.unwrap();
                        let log = log.clone();
                        log.lock().unwrap().connections += 1;
                        readers.spawn(async move {
                            while let Ok(opcode) = stream.read_u16_le().await {
                                let packet = if opcode == 1 {
                                    let mut fields = [0; 13];
                                    stream.read_exact(&mut fields).await.unwrap();
                                    let voice = i16::from_le_bytes(fields[6..8].try_into().unwrap());
                                    assert_eq!(fields[8], 0, "Talk encoding must be UTF-8");
                                    let size = u32::from_le_bytes(fields[9..13].try_into().unwrap());
                                    assert!(size < 1024 * 1024);
                                    let mut text = vec![0; size as usize];
                                    stream.read_exact(&mut text).await.unwrap();
                                    Packet::Talk(voice, String::from_utf8(text).unwrap())
                                } else {
                                    Packet::Control(opcode)
                                };
                                log.lock().unwrap().packets.push(packet);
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
            records,
            task,
        }
    }

    fn take(&self) -> Vec<Packet> {
        std::mem::take(&mut self.records.lock().unwrap().packets)
    }

    fn connections(&self) -> usize {
        self.records.lock().unwrap().connections
    }
}

impl Drop for Bouyomi {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Fixture {
    _dir: TempDir,
    app: AppHarness,
    vox: HttpEngine,
    seika: HttpEngine,
    bouyomi: Bouyomi,
}

impl Fixture {
    async fn new(default: &str, change: impl FnOnce(&mut Value)) -> Self {
        let vox = HttpEngine::start(512).await;
        let seika = HttpEngine::start(900).await;
        let bouyomi = Bouyomi::start().await;
        let mut input = config(default, &seika.url, &vox.url, bouyomi.port);
        for id in CHARACTERS {
            input["mascot"]["characters"][id]["enabled"] = json!(false);
            input["mascot"]["characters"][id]["showOnStartup"] = json!(false);
            input["live2d"]["modelIds"][id] = Value::Null;
        }
        input["tts"]["options"]["zundamonStyle"] = json!(false);
        let secret = "s7-fixture-password";
        input["credentials"]["assistantSeikaPassword"] = json!(secret);
        change(&mut input);
        let (dir, app) = load(&input).await;
        app.settle_io().await;
        Self {
            _dir: dir,
            app,
            vox,
            seika,
            bouyomi,
        }
    }

    async fn admit(&self, index: usize, channel: &str, text: &str) {
        self.app.draw_index(index);
        self.app.admit(comment(channel, text)).await;
    }

    async fn say(&self, index: usize, channel: &str, text: &str) {
        self.admit(index, channel, text).await;
        self.app.settle().await;
    }

    async fn drain_wav(&self) {
        self.app.advance(Duration::from_millis(WAV_MS + 50)).await;
        self.app.settle().await;
    }

    fn wav(&self, source: &HttpEngine) -> Value {
        let event = audio(&self.app);
        assert_eq!(
            STANDARD
                .decode(event["wavBase64"].as_str().unwrap())
                .unwrap(),
            *source.state.wav,
        );
        event
    }

    fn quiet(&self) {
        assert!(self.vox.take().is_empty(), "unexpected VOICEVOX request");
        assert!(self.seika.take().is_empty(), "unexpected Seika request");
        assert!(self.bouyomi.take().is_empty(), "unexpected Bouyomi packet");
        assert!(self.app.take_events("tts-audio").is_empty());
        assert!(self.app.take_events("tts-speak").is_empty());
    }

    fn web(&self, text: &str, voice: &str) {
        let events = self.app.take_events("tts-speak");
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0]["target"], "main");
        assert_eq!(events[0]["payload"]["text"], text);
        assert_eq!(events[0]["payload"]["voice"], voice);
    }

    async fn pause(&self, paused: bool) {
        ipc(&self.app, "set_tts_paused", json!({"paused":paused})).await;
        self.app.settle_io().await;
    }

    async fn listener(&self, voice: Value) {
        ipc(
            &self.app,
            "set_listener_voice",
            json!({"platform":"youtube","authorId":"viewer","voice":voice}),
        )
        .await;
    }

    async fn channel(&self, overrides: Value) {
        let state = get(&self.app).await;
        ipc(
            &self.app,
            "set_channel_overrides",
            json!({"key":OVERRIDE_CHANNEL,"baseRevision":state["revision"],"overrides":overrides}),
        )
        .await;
    }
}

fn assign(config: &mut Value, id: &str, enabled: bool, backend: &str) {
    config["mascot"]["characters"][id]["enabled"] = json!(enabled);
    config["mascot"]["characters"][id]["ttsBackend"] = json!(backend);
}

fn seika_calls(engine: &HttpEngine, cid: u32, text: &str) {
    let calls = engine.take();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].method, Method::POST);
    assert_eq!(calls[0].uri.path(), format!("/SAVE2/{cid}"));
    let body: Value = serde_json::from_slice(&calls[0].body).unwrap();
    assert_eq!(body["talktext"], text);
}

fn query_arg(call: &HttpCall, key: &str) -> String {
    url::form_urlencoded::parse(call.uri.query().unwrap_or_default().as_bytes())
        .find(|(name, _)| name == key)
        .unwrap_or_else(|| panic!("missing {key} in {:?}", call.uri))
        .1
        .into_owned()
}

fn vox_calls(engine: &HttpEngine, speaker: u32, text: &str) {
    let calls = engine.take();
    assert_eq!(calls.len(), 2, "{calls:?}");
    for (call, path) in calls.iter().zip(["/audio_query", "/synthesis"]) {
        assert_eq!(call.method, Method::POST);
        assert_eq!(call.uri.path(), path);
        assert_eq!(query_arg(call, "speaker"), speaker.to_string());
    }
    assert_eq!(query_arg(&calls[0], "text"), text);
}

fn talk(engine: &Bouyomi, voice: i16, text: &str) {
    assert_eq!(engine.take(), [Packet::Talk(voice, text.to_owned())]);
}

async fn preview(app: &AppHarness, state: &Value, seq: u64, patch: Value) -> Result<Value, Value> {
    app.invoke("main", "preview_config", json!({
        "baseRevision":state["revision"],"epoch":state["previewSync"]["epoch"],"seq":seq,"patch":patch
    })).await
}

async fn set_enabled(app: &AppHarness, character: &str, enabled: bool) {
    ipc(
        app,
        "mascot_set_enabled",
        json!({"character":character,"enabled":enabled}),
    )
    .await;
}

fn zip_config(config: &Value) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("config.json", zip::write::SimpleFileOptions::default())
        .unwrap();
    serde_json::to_writer(&mut zip, config).unwrap();
    zip.finish().unwrap().into_inner()
}

fn unpack_config(bytes: &[u8]) -> Value {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut config = Vec::new();
    let path = zip
        .file_names()
        .find(|path| path.rsplit('/').next() == Some("config.json"))
        .expect("backup must contain config.json")
        .to_owned();
    zip.by_name(&path)
        .unwrap()
        .read_to_end(&mut config)
        .unwrap();
    serde_json::from_slice(&config).unwrap()
}

fn bouyomi_launch_path(name: &str) -> (TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    // The readiness guard can see an existing file without a real executable
    // to start if the guard regresses.
    std::fs::write(&path, b"S7 launch path fixture").unwrap();
    (dir, path.to_str().unwrap().to_owned())
}

#[tokio::test]
async fn tts_slot_backend_roundtrips_legacy_missing_null_and_explicit_values() {
    for input in [
        json!({"mascot":{"enabled":true,"alwaysOnTop":false},"tts":{"backend":"voicevox"}}),
        json!({"mascot":{"characters":{"zundamon":{"enabled":true},"metan":{},"tsumugi":{}}}}),
        json!({"mascot":{"characters":{"yukari":{"enabled":true},"unknown":{"ttsBackend":"bad"}}}}),
        json!({"mascot":{"characters":{"zundamon":{"ttsBackend":null},"metan":{"ttsBackend":null},
            "tsumugi":{"ttsBackend":null},"yukari":{"ttsBackend":null}}}}),
    ] {
        let (dir, app) = load(&input).await;
        assert_eq!(app.disk_bytes().await, serde_json::to_vec(&input).unwrap());
        let state = get(&app).await;
        assert_eq!(app.disk_bytes().await, serde_json::to_vec(&input).unwrap());
        assert!(state["config"]["mascot"]["characters"]
            .get("unknown")
            .is_none());
        for id in CHARACTERS {
            assert!(state["config"]["mascot"]["characters"][id]
                .get("ttsBackend")
                .is_none());
        }
        save(&app, |_| {}).await;
        for id in CHARACTERS {
            assert!(app.disk_config().await["mascot"]["characters"][id]
                .get("ttsBackend")
                .is_none());
        }

        // Rotate the four assignments through every row, including OFF rows
        // and rows assigned to the current default.
        for offset in 0..ENGINES.len() {
            save(&app, |cfg| {
                cfg["tts"]["backend"] = json!(ENGINES[offset]);
                for (index, id) in CHARACTERS.into_iter().enumerate() {
                    assign(
                        cfg,
                        id,
                        index % 2 == 0,
                        ENGINES[(offset + index) % ENGINES.len()],
                    );
                }
            })
            .await;
            let reopened = AppHarness::open(dir.path()).await.unwrap();
            let persisted = get(&reopened).await;
            for (index, id) in CHARACTERS.into_iter().enumerate() {
                let row = &persisted["config"]["mascot"]["characters"][id];
                assert_eq!(row["ttsBackend"], ENGINES[(offset + index) % ENGINES.len()]);
                assert_eq!(row["enabled"], index % 2 == 0);
            }
        }
    }
}

#[tokio::test]
async fn tts_slot_backend_rejects_invalid_values_without_partial_commit() {
    let f = Fixture::new("webSpeech", |cfg| {
        assign(cfg, "metan", false, "assistantSeika")
    })
    .await;
    const MARKER: &str = "s7-invalid-input-must-not-escape";
    let old = get(&f.app).await;
    let state = save(&f.app, |cfg| {
        cfg["tts"]["options"]["webSpeechVoice"] = json!("saved")
    })
    .await;
    let disk = f.app.disk_bytes().await;
    let effective = f.app.effective_config().await;

    let mut seq = 0;
    for id in CHARACTERS {
        for bad in [
            json!(MARKER),
            json!(123456),
            json!([MARKER]),
            json!("none"),
            json!("Voicevox"),
            json!(""),
            json!(true),
            json!({}),
        ] {
            let patch = json!({"mascot":{"characters":{(id):{"ttsBackend":bad}}}});
            let mut candidate = state["config"].clone();
            candidate["tts"]["options"]["webSpeechVoice"] = json!("must-not-commit");
            candidate["mascot"]["characters"][id]["ttsBackend"] = bad.clone();
            let stale = f
                .app
                .invoke(
                    "main",
                    "update_config",
                    json!({
                        "newConfig":candidate,"baseRevision":old["revision"],
                    }),
                )
                .await
                .unwrap_err();
            assert_eq!(stale["code"], "revisionConflict");

            seq += 1;
            for route in ["save", "preview", "import", "restore"] {
                let result = match route {
                    "save" => {
                        f.app
                            .invoke(
                                "main",
                                "update_config",
                                json!({
                                    "newConfig":candidate,"baseRevision":state["revision"],
                                }),
                            )
                            .await
                    }
                    "preview" => preview(&f.app, &state, seq, patch.clone()).await,
                    "import" => f.app.import_config(candidate.clone()).await,
                    "restore" => f.app.restore_zip(&zip_config(&candidate)).await,
                    _ => unreachable!(),
                };
                assert!(result.is_err(), "{route} accepted invalid {id}.ttsBackend");
                let error = result.unwrap_err().to_string();
                assert!(
                    error.contains(&format!("mascot.characters.{id}.ttsBackend")),
                    "{route}: {error}"
                );
                assert!(!error.contains(MARKER), "{route}: {error}");
                if let Some(value) = bad.as_str().filter(|value| !value.is_empty()) {
                    assert!(!error.contains(value), "{route}: {error}");
                }
                if bad == json!(123456) {
                    assert!(!error.contains("123456"), "{route}: {error}");
                }
                assert_eq!(f.app.disk_bytes().await, disk, "{route}: {id}");
                assert_eq!(f.app.effective_config().await, effective, "{route}: {id}");
                assert_eq!(get(&f.app).await["revision"], state["revision"]);
                assert!(!format!("{:?}", f.app.take_all_events()).contains(MARKER));
                assert!(!f.app.take_logs().join("\n").contains(MARKER));
            }
        }
    }
}

#[tokio::test]
async fn tts_routes_default_and_eight_mascots_to_assigned_backends() {
    let f = Fixture::new("voicevox", |cfg| {
        for (id, backend) in
            CHARACTERS
                .into_iter()
                .zip(["bouyomi", "voicevox", "assistantSeika", "webSpeech"].into_iter().cycle())
        {
            assign(cfg, id, true, backend);
        }
        cfg["tts"]["options"]["zundamonStyle"] = json!(true);
    })
    .await;
    for (index, id) in CHARACTERS.into_iter().enumerate() {
        f.say(index, DEFAULT_CHANNEL, TEXT).await;
        assert_eq!(f.app.last_assignment().await.as_deref(), Some(id));
        match id {
            "zundamon" => {
                let packets = f.bouyomi.take();
                assert!(
                    matches!(&packets[..], [Packet::Talk(1, text)]
                    if text.starts_with("確認") && text.contains("のだ") && text != TEXT),
                    "{packets:?}"
                );
            }
            "no7" => talk(&f.bouyomi, 1, TEXT),
            "metan" | "zunko" => {
                vox_calls(&f.vox, if id == "metan" { 2 } else { 107 }, TEXT);
                f.wav(&f.vox);
                f.drain_wav().await;
            }
            "tsumugi" | "mochiko" => {
                seika_calls(&f.seika, 14, TEXT);
                f.wav(&f.seika);
                f.drain_wav().await;
            }
            "yukari" | "hau" => f.web(TEXT, "global-voice"),
            _ => unreachable!(),
        }
        f.quiet();
    }

    ipc(&f.app, "tts_speak_text", json!({"text":"手動の読み上げ"})).await;
    f.app.settle().await;
    vox_calls(&f.vox, 8, "手動の読み上げ");
    let manual = f.wav(&f.vox);
    assert!(f
        .app
        .playback_registration(manual["utteranceId"].as_str().unwrap())
        .await["character"]
        .is_null());
    f.drain_wav().await;
    for id in CHARACTERS {
        set_enabled(&f.app, id, false).await;
    }
    f.say(0, DEFAULT_CHANNEL, TEXT).await;
    vox_calls(&f.vox, 8, TEXT);
    f.wav(&f.vox);
    f.quiet();
}

#[tokio::test]
async fn tts_yukari_inheritance_and_parent_off_keep_legacy_semantics() {
    for (parent, kind, expected) in [
        ("voicevox", "voicevox", "assistantSeika"),
        ("voicevox", "aivisSpeech", "assistantSeika"),
        ("bouyomi", "voicevox", "assistantSeika"),
        ("assistantSeika", "voicevox", "assistantSeika"),
        ("webSpeech", "voicevox", "webSpeech"),
        ("none", "voicevox", "none"),
    ] {
        let f = Fixture::new(parent, |cfg| {
            cfg["mascot"]["characters"]["yukari"]["enabled"] = json!(true);
            cfg["tts"]["options"]["voicevoxEngine"] = json!(kind);
        })
        .await;
        f.say(0, DEFAULT_CHANNEL, TEXT).await;
        match expected {
            "assistantSeika" => {
                seika_calls(&f.seika, 13, TEXT);
                f.wav(&f.seika);
            }
            "webSpeech" => f.web(TEXT, "global-voice"),
            _ => (),
        }
        f.quiet();
    }

    for assigned in ENGINES {
        for (parent, enabled) in [("voicevox", true), ("none", true), ("voicevox", false)] {
            let f = Fixture::new(parent, |cfg| {
                cfg["tts"]["enabled"] = json!(enabled);
                assign(cfg, "yukari", true, assigned);
            })
            .await;
            f.say(0, DEFAULT_CHANNEL, TEXT).await;
            if enabled && parent != "none" {
                assert_eq!(f.app.last_assignment().await.as_deref(), Some("yukari"));
                match assigned {
                    "voicevox" => {
                        vox_calls(&f.vox, 8, TEXT);
                        f.wav(&f.vox);
                    }
                    "bouyomi" => talk(&f.bouyomi, 1, TEXT),
                    "assistantSeika" => {
                        seika_calls(&f.seika, 13, TEXT);
                        f.wav(&f.seika);
                    }
                    "webSpeech" => f.web(TEXT, "global-voice"),
                    _ => unreachable!(),
                }
            }
            f.quiet();
        }
    }
}

#[tokio::test]
async fn tts_assigned_backend_uses_its_voice_namespace_and_legacy_fallback() {
    let f = Fixture::new("bouyomi", |cfg| {
        assign(cfg, "zundamon", true, "voicevox");
        assign(cfg, "metan", true, "assistantSeika");
        assign(cfg, "tsumugi", true, "webSpeech");
        assign(cfg, "yukari", true, "voicevox");
        cfg["mascot"]["characters"]["zundamon"]["voicevoxSpeakerId"] = json!(20);
    })
    .await;

    f.listener(json!({"voicevoxSpeaker":0,"assistantSeikaCid":0,"webSpeechVoice":"listener-web","bouyomiVoice":4})).await;
    f.say(0, OVERRIDE_CHANNEL, TEXT).await;
    vox_calls(&f.vox, 0, TEXT);
    f.wav(&f.vox);
    f.drain_wav().await;
    f.say(1, OVERRIDE_CHANNEL, TEXT).await;
    seika_calls(&f.seika, 0, TEXT);
    f.wav(&f.seika);
    f.drain_wav().await;
    f.say(2, OVERRIDE_CHANNEL, TEXT).await;
    f.web(TEXT, "listener-web");

    f.listener(json!({})).await;
    for (channel, voice) in [(OVERRIDE_CHANNEL, 7), (DEFAULT_CHANNEL, 20)] {
        f.say(0, channel, TEXT).await;
        vox_calls(&f.vox, voice, TEXT);
        f.wav(&f.vox);
        f.drain_wav().await;
    }
    for (channel, cid) in [(OVERRIDE_CHANNEL, 12), (DEFAULT_CHANNEL, 14)] {
        f.say(1, channel, TEXT).await;
        seika_calls(&f.seika, cid, TEXT);
        f.wav(&f.seika);
        f.drain_wav().await;
    }
    for (channel, voice) in [
        (OVERRIDE_CHANNEL, "channel-voice"),
        (DEFAULT_CHANNEL, "global-voice"),
    ] {
        f.say(2, channel, TEXT).await;
        f.web(TEXT, voice);
    }
    f.say(3, DEFAULT_CHANNEL, TEXT).await;
    vox_calls(&f.vox, 8, TEXT);
    f.wav(&f.vox);
    f.drain_wav().await;

    let state = get(&f.app).await;
    for (id, field) in [
        ("yukari", "voicevoxSpeakerId"),
        ("metan", "assistantSeikaCid"),
    ] {
        let mut candidate = state["config"].clone();
        candidate["mascot"]["characters"][id][field] = json!(0);
        f.app
            .invoke(
                "main",
                "update_config",
                json!({
                    "newConfig":candidate,"baseRevision":state["revision"],
                }),
            )
            .await
            .expect_err("D6 strict input restriction");
    }
    save(&f.app, |cfg| {
        cfg["mascot"]["characters"]["zundamon"]
            .as_object_mut()
            .unwrap()
            .remove("voicevoxSpeakerId");
        assign(cfg, "yukari", true, "assistantSeika");
    })
    .await;
    f.say(0, DEFAULT_CHANNEL, TEXT).await;
    vox_calls(&f.vox, 3, TEXT);
    f.wav(&f.vox);
    f.drain_wav().await;
    save(&f.app, |cfg| {
        cfg["tts"]["options"]["voicevoxEngine"] = json!("aivisSpeech")
    })
    .await;
    for (channel, speaker) in [(DEFAULT_CHANNEL, 8), (OVERRIDE_CHANNEL, 7)] {
        f.say(0, channel, TEXT).await;
        vox_calls(&f.vox, speaker, TEXT);
        f.wav(&f.vox);
        f.drain_wav().await;
    }
    save(&f.app, |cfg| {
        cfg["tts"]["options"]["voicevoxEngine"] = json!("voicevox")
    })
    .await;
    f.say(3, DEFAULT_CHANNEL, TEXT).await;
    seika_calls(&f.seika, 13, TEXT);
    f.wav(&f.seika);
    f.drain_wav().await;

    f.vox.fail_next(StatusCode::BAD_REQUEST);
    f.say(0, OVERRIDE_CHANNEL, TEXT).await;
    let retry = f.vox.take();
    assert_eq!(retry.len(), 3, "{retry:?}");
    assert_eq!(
        retry.iter().map(|call| call.uri.path()).collect::<Vec<_>>(),
        ["/audio_query", "/audio_query", "/synthesis"]
    );
    assert_eq!(
        retry
            .iter()
            .map(|call| query_arg(call, "speaker"))
            .collect::<Vec<_>>(),
        ["7", "8", "8"]
    );
    f.wav(&f.vox);
    f.drain_wav().await;

    save(&f.app, |cfg| {
        assign(cfg, "tsumugi", true, "bouyomi");
        cfg["tts"]["options"]["dictionary"] = json!([{"from":"確認","to":"検証","regex":false}]);
    })
    .await;
    f.listener(json!({"bouyomiVoice":4})).await;
    f.say(2, OVERRIDE_CHANNEL, TEXT).await;
    talk(&f.bouyomi, 4, "検証します");
    f.listener(json!({})).await;
    for (channel, voice) in [(OVERRIDE_CHANNEL, 3), (DEFAULT_CHANNEL, 1)] {
        f.say(2, channel, TEXT).await;
        talk(&f.bouyomi, voice, "検証します");
    }

    for (index, source, backend, id, voice, expected_notices) in [
        (0, &f.vox, "voicevox", "zundamon", "global-voice", 1),
        (1, &f.seika, "assistantSeika", "metan", "listener-web", 1),
        (0, &f.vox, "voicevox", "zundamon", "global-voice", 0),
        (1, &f.seika, "assistantSeika", "metan", "listener-web", 0),
    ] {
        f.listener(if voice == "listener-web" {
            json!({"webSpeechVoice":voice})
        } else {
            json!({})
        })
        .await;
        // AssistantSeika retries a 503 once before falling back to Web Speech.
        let attempts = if backend == "assistantSeika" { 2 } else { 1 };
        for _ in 0..attempts {
            source.fail_next(StatusCode::SERVICE_UNAVAILABLE);
        }
        f.say(index, OVERRIDE_CHANNEL, TEXT).await;
        assert_eq!(source.take().len(), attempts);
        f.web("検証します", voice);
        assert_eq!(f.app.last_assignment().await.as_deref(), Some(id));
        let notices = f.app.take_events("tts-notice");
        assert_eq!(notices.len(), expected_notices, "{backend}: {notices:?}");
        if let Some(notice) = notices.first() {
            assert_eq!(notice["payload"]["backend"], backend);
        }
        f.quiet();
    }

    let closed = tokio::net::TcpSocket::new_v4().unwrap();
    closed.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let unused_port = closed.local_addr().unwrap().port();
    save(&f.app, |cfg| {
        cfg["tts"]["backend"] = json!("voicevox");
        cfg["tts"]["options"]["bouyomiPort"] = json!(unused_port);
    })
    .await;
    f.listener(json!({"webSpeechVoice":"listener-web"})).await;
    f.say(2, OVERRIDE_CHANNEL, TEXT).await;
    f.web("検証します", "listener-web");
    assert_eq!(f.app.last_assignment().await.as_deref(), Some("tsumugi"));
    let notices = f.app.take_events("tts-notice");
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0]["payload"]["backend"], "bouyomi");
    f.quiet();
}

#[tokio::test]
async fn tts_assignment_preview_respects_barrier_and_worker_snapshot() {
    let f = Fixture::new("webSpeech", |cfg| {
        assign(cfg, "zundamon", true, "bouyomi");
        assign(cfg, "metan", true, "voicevox");
        assign(cfg, "yukari", false, "assistantSeika");
    })
    .await;
    let saved = get(&f.app).await;
    let disk = f.app.disk_bytes().await;
    let clear = json!({"mascot":{"characters":{"zundamon":{"ttsBackend":null}}}});
    let applied = preview(&f.app, &saved, 1, clear.clone()).await.unwrap();
    assert_eq!(applied["appliedPatch"], clear);
    assert_eq!(
        f.app.effective_config().await["mascot"]["characters"]["metan"]["ttsBackend"],
        "voicevox"
    );
    assert_eq!(
        f.app.effective_config().await["mascot"]["characters"]["yukari"]["ttsBackend"],
        "assistantSeika"
    );
    f.say(0, DEFAULT_CHANNEL, TEXT).await;
    f.web(TEXT, "global-voice");
    f.quiet();

    for patch in [
        json!({"mascot":{"characters":{"unknown":{"ttsBackend":"webSpeech"}}}}),
        json!({"mascot":{"characters":{"zundamon":{"ttsBackend":"none"}}}}),
    ] {
        preview(&f.app, &saved, 2, patch).await.unwrap_err();
    }
    assert_eq!(f.app.disk_bytes().await, disk);
    ipc(
        &f.app,
        "clear_config_preview",
        json!({"epoch":saved["previewSync"]["epoch"],"seq":3}),
    )
    .await;
    if let Ok(result) = preview(&f.app, &saved, 2, clear.clone()).await {
        assert_eq!(result["appliedPatch"], json!({}));
    }
    f.say(0, DEFAULT_CHANNEL, TEXT).await;
    talk(&f.bouyomi, 1, TEXT);

    f.say(1, DEFAULT_CHANNEL, "先行 WAV").await;
    vox_calls(&f.vox, 2, "先行 WAV");
    f.wav(&f.vox);
    let deadline = f.app.play_until().await.unwrap();
    f.admit(0, DEFAULT_CHANNEL, "旧割当のジョブ").await;
    f.app.settle_io().await;
    assert_eq!(f.app.last_assignment().await.as_deref(), Some("zundamon"));
    f.quiet();

    preview(
        &f.app,
        &saved,
        4,
        json!({
            "tts":{"options":{"bouyomiVoice":6}},
            "mascot":{"characters":{"zundamon":{"ttsBackend":"assistantSeika"}}},
        }),
    )
    .await
    .unwrap();
    set_enabled(&f.app, "yukari", true).await;
    let disk_after_toggle = f.app.disk_config().await;
    assert_eq!(
        disk_after_toggle["mascot"]["characters"]["zundamon"]["ttsBackend"],
        "bouyomi"
    );
    assert_eq!(
        disk_after_toggle["mascot"]["characters"]["yukari"]["ttsBackend"],
        "assistantSeika"
    );
    assert_eq!(
        disk_after_toggle["mascot"]["characters"]["yukari"]["enabled"],
        true
    );

    let current = get(&f.app).await;
    let mut candidate = current["config"].clone();
    candidate["mascot"]["characters"]["zundamon"]["ttsBackend"] = json!("webSpeech");
    candidate["tts"]["options"]["bouyomiVoice"] = json!(9);
    let error = f
        .app
        .invoke(
            "main",
            "update_config",
            json!({
                "newConfig":candidate,"baseRevision":saved["revision"],
                "previewBarrier":{"epoch":saved["previewSync"]["epoch"],"seq":4},
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(error["code"], "revisionConflict");
    assert_eq!(f.app.disk_config().await, disk_after_toggle);

    let committed = ipc(
        &f.app,
        "update_config",
        json!({
            "newConfig":candidate,"baseRevision":current["revision"],
            "previewBarrier":{"epoch":current["previewSync"]["epoch"],"seq":5},
        }),
    )
    .await;
    if let Ok(result) = preview(
        &f.app,
        &current,
        4,
        json!({"mascot":{"characters":{"zundamon":{"ttsBackend":"assistantSeika"}}}}),
    )
    .await
    {
        assert_eq!(result["appliedPatch"], json!({}));
    }
    assert_eq!(
        committed["config"]["mascot"]["characters"]["zundamon"]["ttsBackend"],
        "webSpeech"
    );
    f.admit(0, DEFAULT_CHANNEL, "新割当のジョブ").await;
    f.app.set_time(deadline).await;
    f.app.settle().await;
    talk(&f.bouyomi, 1, "旧割当のジョブ");
    f.web("新割当のジョブ", "global-voice");
    f.quiet();
}

#[tokio::test]
async fn tts_channel_voice_is_stamped_at_enqueue_and_channel_off_purges() {
    let f = Fixture::new("webSpeech", |cfg| assign(cfg, "zundamon", true, "voicevox")).await;
    f.app.hold_worker();
    f.admit(0, OVERRIDE_CHANNEL, "古い声").await;
    f.channel(
        json!({"ttsVoice":{"bouyomiVoice":5,"voicevoxSpeaker":49,"webSpeechVoice":"other-field"}}),
    )
    .await;
    f.admit(0, OVERRIDE_CHANNEL, "新しい声").await;
    save(&f.app, |cfg| assign(cfg, "zundamon", true, "bouyomi")).await;
    f.app.release_worker();
    f.app.settle().await;
    assert_eq!(
        f.bouyomi.take(),
        [
            Packet::Talk(3, "古い声".into()),
            Packet::Talk(5, "新しい声".into()),
        ]
    );
    f.quiet();

    f.app.hold_worker();
    f.admit(0, OVERRIDE_CHANNEL, "破棄する").await;
    f.admit(0, DEFAULT_CHANNEL, "残す").await;
    f.channel(json!({"ttsEnabled":false,"ttsVoice":{"bouyomiVoice":5}}))
        .await;
    f.admit(0, OVERRIDE_CHANNEL, "今後も受け付けない").await;
    f.app.release_worker();
    f.app.settle().await;
    talk(&f.bouyomi, 1, "残す");
    f.quiet();
}

#[tokio::test]
async fn tts_targeted_test_uses_selected_engine_and_never_autolaunches() {
    let (_launcher, launch_path) = bouyomi_launch_path("fixture-bouyomi.exe");
    let f = Fixture::new("webSpeech", |cfg| {
        assign(cfg, "zundamon", true, "voicevox");
        assign(cfg, "metan", true, "voicevox");
        assign(cfg, "tsumugi", false, "voicevox");
        assign(cfg, "yukari", true, "assistantSeika");
        cfg["mascot"]["characters"]["zundamon"]["voicevoxSpeakerId"] = json!(0);
        cfg["tts"]["options"]["voicevoxAutoLaunch"] = json!(true);
        cfg["tts"]["options"]["bouyomiPath"] = json!(launch_path);
        cfg["tts"]["options"]["queue"] = json!({"maxPending":8,"maxWaitSec":0});
        cfg["tts"]["options"]["dictionary"] =
            json!([{"from":"読み上げ","to":"音声","regex":false}]);
    })
    .await;
    assert!(f
        .vox
        .take()
        .iter()
        .all(|call| call.uri.path() == "/version"));
    f.say(2, OVERRIDE_CHANNEL, TEXT).await;
    seika_calls(&f.seika, 12, TEXT);
    f.wav(&f.seika);
    f.drain_wav().await;
    let previous = f.app.last_assignment().await;
    assert_eq!(previous.as_deref(), Some("yukari"));

    let targeted = json!({"backend":"voicevox","character":"zundamon"});
    assert_eq!(
        f.app
            .invoke("mascot-yukari", "test_tts", targeted.clone())
            .await
            .unwrap_err(),
        "forbidden"
    );
    for args in [
        json!({"backend":"unknown"}),
        json!({"backend":"none"}),
        json!({"backend":3}),
        json!({"backend":true}),
        json!({"backend":[]}),
        json!({"backend":null}),
        json!({"backend":"voicevox","character":true}),
    ] {
        assert_eq!(
            f.app.invoke("main", "test_tts", args).await.unwrap_err(),
            "invalidInput"
        );
    }
    for args in [
        json!({"backend":"voicevox","character":"tsumugi"}),
        json!({"backend":"assistantSeika","character":"zundamon"}),
    ] {
        assert_eq!(
            f.app.invoke("main", "test_tts", args).await.unwrap_err(),
            "targetUnavailable"
        );
    }
    for (parent, enabled) in [("none", true), ("webSpeech", false)] {
        save(&f.app, |cfg| {
            cfg["tts"]["backend"] = json!(parent);
            cfg["tts"]["enabled"] = json!(enabled);
        })
        .await;
        assert_eq!(
            f.app
                .invoke("main", "test_tts", targeted.clone())
                .await
                .unwrap_err(),
            "読み上げが無効です"
        );
    }
    save(&f.app, |cfg| {
        cfg["tts"]["backend"] = json!("webSpeech");
        cfg["tts"]["enabled"] = json!(true);
    })
    .await;
    f.pause(true).await;
    assert_eq!(
        f.app
            .invoke("main", "test_tts", targeted.clone())
            .await
            .unwrap_err(),
        "読み上げは一時停止中です"
    );
    f.pause(false).await;
    f.quiet();

    f.listener(json!({"voicevoxSpeaker":31,"assistantSeikaCid":32,"webSpeechVoice":"targeted-must-ignore"})).await;
    f.app.hold_worker();
    for (backend, character) in [
        ("voicevox", Some("zundamon")),
        ("voicevox", Some("metan")),
        ("assistantSeika", Some("yukari")),
        ("voicevox", None),
        ("webSpeech", None),
    ] {
        let mut args = json!({"backend":backend});
        if let Some(id) = character {
            args["character"] = json!(id);
        }
        assert_eq!(ipc(&f.app, "test_tts", args).await, ACCEPTED);
    }
    f.quiet();
    f.app.release_worker();
    for speaker in [0, 2] {
        f.app.settle().await;
        vox_calls(&f.vox, speaker, "音声テストです");
        f.wav(&f.vox);
        f.app.advance(Duration::from_millis(WAV_MS + 50)).await;
    }
    f.app.settle().await;
    seika_calls(&f.seika, 13, "音声テストです");
    f.wav(&f.seika);
    f.drain_wav().await;
    vox_calls(&f.vox, 8, "音声テストです");
    f.wav(&f.vox);
    f.drain_wav().await;
    f.web("音声テストです", "global-voice");
    f.quiet();
    assert_eq!(f.app.last_assignment().await, previous);

    let state = get(&f.app).await;
    preview(
        &f.app,
        &state,
        1,
        json!({"mascot":{"characters":{"zundamon":{"ttsBackend":"bouyomi"}}}}),
    )
    .await
    .unwrap();
    let connections = f.bouyomi.connections();
    assert_eq!(
        ipc(
            &f.app,
            "test_tts",
            json!({"backend":"bouyomi","character":"zundamon"})
        )
        .await,
        ACCEPTED
    );
    f.app.settle().await;
    talk(&f.bouyomi, 1, "音声テストです");
    assert_eq!(f.bouyomi.connections(), connections + 1);
    ipc(
        &f.app,
        "clear_config_preview",
        json!({"epoch":state["previewSync"]["epoch"],"seq":2}),
    )
    .await;

    for change in ["disabled", "reassigned"] {
        f.app.hold_worker();
        assert_eq!(ipc(&f.app, "test_tts", targeted.clone()).await, ACCEPTED);
        if change == "disabled" {
            set_enabled(&f.app, "zundamon", false).await;
        } else {
            save(&f.app, |cfg| assign(cfg, "zundamon", true, "webSpeech")).await;
        }
        f.app.release_worker();
        f.app.settle().await;
        f.quiet();
        save(&f.app, |cfg| assign(cfg, "zundamon", true, "voicevox")).await;
    }

    for _ in 0..2 {
        f.vox.fail_next(StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(ipc(&f.app, "test_tts", targeted.clone()).await, ACCEPTED);
        f.app.settle().await;
        let requests = f.vox.take();
        assert_eq!(requests.len(), 1, "{requests:?}");
        assert_eq!(requests[0].uri.path(), "/audio_query");
        let notices = f.app.take_events("tts-notice");
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(notices[0]["payload"]["backend"], "voicevox");
        let payload = &notices[0]["payload"];
        assert_eq!(
            payload["level"].as_str().or(payload["severity"].as_str()),
            Some("warn")
        );
        let outputs = format!("{notices:?} {:?}", f.app.take_logs());
        assert!(!outputs.contains(&f.vox.url));
        assert!(!outputs.contains("s7-fixture-password"));
        f.quiet();
    }
    assert_eq!(f.app.last_assignment().await, previous);

    f.app.hold_worker();
    let mut full = false;
    for _ in 0..=8 {
        match f.app.invoke("main", "test_tts", targeted.clone()).await {
            Ok(result) => assert_eq!(result, ACCEPTED),
            Err(error) => {
                assert_eq!(error, FULL);
                full = true;
                break;
            }
        }
    }
    assert!(full, "targeted test must use the bounded common queue");
    f.app.clear_tts().await;
    f.app.release_worker();
    f.app.settle().await;
    f.quiet();

    save(&f.app, |cfg| cfg["tts"]["backend"] = json!("bouyomi")).await;
    let queued = f.app.queue_snapshot().await;
    assert_eq!(
        ipc(&f.app, "test_tts", json!({})).await,
        "棒読みちゃんにテスト送信しました"
    );
    f.app.settle_io().await;
    talk(&f.bouyomi, 1, "音声テストです");
    assert_eq!(f.app.queue_snapshot().await, queued);
    save(&f.app, |cfg| {
        cfg["tts"]["backend"] = json!("assistantSeika")
    })
    .await;
    f.app.hold_worker();
    assert_eq!(ipc(&f.app, "test_tts", json!({})).await, ACCEPTED);
    f.quiet();
    f.app.release_worker();
    f.app.settle().await;
    seika_calls(&f.seika, 14, "音声テストです");
    f.wav(&f.seika);
    f.quiet();
}

#[tokio::test]
async fn tts_mixed_wav_and_bouyomi_obey_fifo_deadline_and_cancel() {
    for action in ["deadline", "skip", "clear", "pause"] {
        let f = Fixture::new("voicevox", |cfg| {
            assign(cfg, "zundamon", true, "bouyomi");
            assign(cfg, "metan", true, "voicevox");
            assign(cfg, "yukari", true, "assistantSeika");
        })
        .await;
        let start = f.app.time();
        f.say(1, DEFAULT_CHANNEL, "最初の WAV").await;
        vox_calls(&f.vox, 2, "最初の WAV");
        f.wav(&f.vox);
        let first_deadline = f.app.play_until().await.unwrap();
        assert_eq!(first_deadline - start, Duration::from_millis(WAV_MS + 50));

        f.admit(2, DEFAULT_CHANNEL, "次の WAV").await;
        f.admit(0, DEFAULT_CHANNEL, "WAV の後の Talk").await;
        f.app.settle_io().await;
        assert!(f.bouyomi.take().is_empty());
        f.app.set_time(first_deadline).await;
        f.app.settle().await;
        seika_calls(&f.seika, 13, "次の WAV");
        let second = f.wav(&f.seika);
        let deadline = f.app.play_until().await.unwrap();
        assert_eq!(
            deadline - first_deadline,
            Duration::from_millis(WAV_MS + 50)
        );
        f.app.set_time(deadline - Duration::from_millis(1)).await;
        f.app.settle_io().await;
        assert!(f.bouyomi.take().is_empty(), "{action}");
        match action {
            "deadline" => {
                f.app.set_time(deadline).await;
                f.app.settle().await;
                talk(&f.bouyomi, 1, "WAV の後の Talk");
            }
            "skip" => {
                f.app.skip_tts(&second["utteranceId"]).await;
                f.app.settle_io().await;
                assert!(f.app.time() < deadline);
                talk(&f.bouyomi, 1, "WAV の後の Talk");
            }
            "clear" => f.app.clear_tts().await,
            "pause" => {
                f.pause(true).await;
                assert_eq!(
                    f.bouyomi.take(),
                    [Packet::Control(0x0010), Packet::Control(0x0040)]
                );
                f.pause(false).await;
                assert_eq!(f.bouyomi.take(), [Packet::Control(0x0020)]);
            }
            _ => unreachable!(),
        }
        f.app.set_time(deadline + Duration::from_millis(1)).await;
        f.app.settle().await;
        f.quiet();

        // There is no external playback-completion event from Bouyomi.
        let now = f.app.time();
        f.say(0, DEFAULT_CHANNEL, "Talk が先").await;
        talk(&f.bouyomi, 1, "Talk が先");
        f.say(1, DEFAULT_CHANNEL, "後続 WAV").await;
        vox_calls(&f.vox, 2, "後続 WAV");
        f.wav(&f.vox);
        assert_eq!(f.app.time(), now);
        f.quiet();
    }

    // Targeted jobs must go through the same gate as comments.
    let f = Fixture::new("voicevox", |cfg| {
        assign(cfg, "zundamon", true, "bouyomi");
        assign(cfg, "metan", true, "voicevox");
    })
    .await;
    f.say(1, DEFAULT_CHANNEL, TEXT).await;
    vox_calls(&f.vox, 2, TEXT);
    f.wav(&f.vox);
    let deadline = f.app.play_until().await.unwrap();
    assert_eq!(
        ipc(
            &f.app,
            "test_tts",
            json!({"backend":"bouyomi","character":"zundamon"})
        )
        .await,
        ACCEPTED
    );
    f.app.set_time(deadline - Duration::from_millis(1)).await;
    f.app.settle_io().await;
    f.quiet();
    f.app.set_time(deadline).await;
    f.app.settle().await;
    talk(&f.bouyomi, 1, "読み上げテストです");
    f.quiet();
}

#[tokio::test]
async fn tts_bouyomi_slot_only_receives_pause_clear_and_resume() {
    let other = Bouyomi::start().await;
    for action in [
        "same",
        "new-endpoint",
        "removed",
        "parent-none",
        "becomes-active",
    ] {
        let f = Fixture::new(
            if action == "parent-none" || action == "becomes-active" {
                "none"
            } else {
                "voicevox"
            },
            |cfg| {
                assign(cfg, "zundamon", true, "bouyomi");
                assign(cfg, "metan", true, "bouyomi");
            },
        )
        .await;
        f.pause(true).await;
        let stopped = f.bouyomi.take();
        if action == "parent-none" || action == "becomes-active" {
            assert!(stopped.is_empty());
        } else {
            assert_eq!(stopped, [Packet::Control(0x0010), Packet::Control(0x0040)]);
        }
        assert!(other.take().is_empty());
        if action == "new-endpoint" || action == "becomes-active" {
            save(&f.app, |cfg| {
                cfg["tts"]["backend"] = json!("voicevox");
                cfg["tts"]["options"]["bouyomiPort"] = json!(other.port);
            })
            .await;
        }
        if action == "removed" {
            save(&f.app, |cfg| {
                assign(cfg, "zundamon", true, "webSpeech");
                assign(cfg, "metan", true, "assistantSeika");
                cfg["tts"]["options"]["bouyomiPort"] = json!(other.port);
            })
            .await;
        }
        f.pause(false).await;
        let old_resume = f.bouyomi.take();
        let new_resume = other.take();
        assert_eq!(
            old_resume,
            if ["same", "new-endpoint", "removed"].contains(&action) {
                vec![Packet::Control(0x0020)]
            } else {
                vec![]
            },
            "{action}"
        );
        assert_eq!(
            new_resume,
            if ["new-endpoint", "becomes-active"].contains(&action) {
                vec![Packet::Control(0x0020)]
            } else {
                vec![]
            },
            "{action}"
        );
        f.quiet();
    }

    // Stop history belongs to the latest pause, not all earlier cycles.
    let f = Fixture::new("voicevox", |cfg| assign(cfg, "zundamon", true, "bouyomi")).await;
    f.pause(true).await;
    assert_eq!(
        f.bouyomi.take(),
        [Packet::Control(0x0010), Packet::Control(0x0040)]
    );
    f.pause(false).await;
    assert_eq!(f.bouyomi.take(), [Packet::Control(0x0020)]);
    save(&f.app, |cfg| cfg["tts"]["backend"] = json!("none")).await;
    f.pause(true).await;
    f.pause(false).await;
    f.quiet();
}

#[tokio::test]
async fn tts_autolaunch_uses_saved_assignments_and_existing_engine_guards() {
    // An already reachable fake records readiness checks and stops the existing
    // launcher before subprocess creation. No real engine or elevation prompt
    // participates in the acceptance run.
    let (_launcher, launch_path) = bouyomi_launch_path("fixture-bouyomi.exe");
    for (parent, enabled, assignments, path, checks) in [
        ("voicevox", true, 2, launch_path.as_str(), 1),
        ("voicevox", false, 2, launch_path.as_str(), 1),
        ("voicevox", true, 0, launch_path.as_str(), 0),
        ("voicevox", true, 2, "", 0),
        ("none", true, 2, launch_path.as_str(), 0),
    ] {
        let f = Fixture::new(parent, |cfg| {
            cfg["tts"]["enabled"] = json!(enabled);
            cfg["tts"]["options"]["bouyomiPath"] = json!(path);
            cfg["tts"]["options"]["bouyomiLaunchElevated"] = json!(assignments == 2);
            for (index, id) in ["zundamon", "metan"].into_iter().enumerate() {
                assign(cfg, id, index < assignments, "bouyomi");
            }
        })
        .await;
        assert_eq!(
            f.bouyomi.connections(),
            checks,
            "{parent} {enabled} {assignments} {path}"
        );
        f.quiet();
    }
    let f = Fixture::new("webSpeech", |cfg| {
        assign(cfg, "zundamon", false, "bouyomi");
        assign(cfg, "metan", true, "webSpeech");
        cfg["tts"]["options"]["bouyomiPath"] = json!(launch_path);
    })
    .await;
    let state = get(&f.app).await;
    preview(
        &f.app,
        &state,
        1,
        json!({
            "mascot":{"characters":{"metan":{"ttsBackend":"bouyomi"}}}
        }),
    )
    .await
    .unwrap();
    f.app.settle_io().await;
    assert_eq!(f.bouyomi.connections(), 0);
    let mut incoming = f.app.export_config().await.unwrap();
    assign(&mut incoming, "metan", true, "bouyomi");
    f.app.import_config(incoming).await.unwrap();
    f.app.settle_io().await;
    assert_eq!(f.bouyomi.connections(), 0);

    save(&f.app, |cfg| assign(cfg, "metan", false, "bouyomi")).await;
    f.app.settle_io().await;
    assert_eq!(f.bouyomi.connections(), 0);
    set_enabled(&f.app, "zundamon", true).await;
    f.app.settle_io().await;
    assert_eq!(
        f.bouyomi.connections(),
        1,
        "ON commits an active Bouyomi slot"
    );
    set_enabled(&f.app, "zundamon", false).await;
    f.app.settle_io().await;
    assert_eq!(f.bouyomi.connections(), 1, "OFF does not run ensure");
    save(&f.app, |cfg| assign(cfg, "metan", true, "bouyomi")).await;
    f.app.settle_io().await;
    assert_eq!(
        f.bouyomi.connections(),
        2,
        "full save runs the existing check"
    );
    f.quiet();

    #[cfg(windows)]
    for (parent, kind, flag, loopback, enabled, should_probe) in [
        ("webSpeech", "voicevox", true, true, true, true),
        ("webSpeech", "voicevox", true, true, false, true),
        ("webSpeech", "aivisSpeech", true, true, true, false),
        ("webSpeech", "voicevox", false, true, true, false),
        ("webSpeech", "voicevox", true, false, true, false),
        ("none", "voicevox", true, true, true, false),
    ] {
        let f = Fixture::new(parent, |cfg| {
            assign(cfg, "zundamon", true, "voicevox");
            assign(cfg, "metan", true, "voicevox");
            cfg["tts"]["enabled"] = json!(enabled);
            cfg["tts"]["options"]["voicevoxEngine"] = json!(kind);
            cfg["tts"]["options"]["voicevoxAutoLaunch"] = json!(flag);
            if !loopback {
                // TEST-NET address. The launcher must reject it before probing.
                cfg["tts"]["options"]["voicevoxUrl"] = json!("http://192.0.2.1:50021");
            }
        })
        .await;
        let startup = f.vox.take();
        assert_eq!(
            startup.len(),
            usize::from(should_probe),
            "{parent} {kind} {flag} {loopback} {enabled}"
        );
        assert!(startup
            .iter()
            .all(|call| call.method == Method::GET && call.uri.path() == "/version"));
        save(&f.app, |cfg| {
            cfg["tts"]["options"]["voicevoxSpeaker"] = json!(9)
        })
        .await;
        f.app.settle_io().await;
        f.quiet();
    }
}

#[tokio::test]
async fn tts_assignments_survive_portable_and_backup_roundtrip_with_local_settings() {
    let source = Fixture::new("voicevox", |cfg| {
        for (index, id) in CHARACTERS.into_iter().enumerate() {
            assign(cfg, id, index != 2, ENGINES[index % ENGINES.len()]);
        }
        cfg["credentials"]["assistantSeikaPassword"] = json!("assistantSeika");
        cfg["tts"]["options"]["assistantSeikaUsername"] = json!("source-private-user");
        cfg["tts"]["options"]["bouyomiPath"] = json!("source-private-bouyomi.exe");
        cfg["tts"]["options"]["bouyomiLaunchElevated"] = json!(false);
        cfg["tts"]["options"]["assistantSeikaCid"] = json!(0);
    })
    .await;
    save(&source.app, |_| {}).await;
    let state = get(&source.app).await;
    preview(
        &source.app,
        &state,
        1,
        json!({"mascot":{"characters":{
            "zundamon":{"ttsBackend":"webSpeech"},"tsumugi":{"ttsBackend":null}
        }}}),
    )
    .await
    .unwrap();
    let exported = source.app.export_config().await.unwrap();
    let backup = source.app.backup_zip().await.unwrap();
    let archived = unpack_config(&backup);

    for portable in [&exported, &archived] {
        assert_eq!(portable["tts"]["backend"], "voicevox");
        assert_eq!(portable["tts"]["options"]["voicevoxSpeaker"], 8);
        assert_eq!(portable["tts"]["options"]["bouyomiVoice"], 1);
        assert_eq!(portable["tts"]["options"]["assistantSeikaCid"], 0);
        assert_eq!(
            portable["tts"]["options"]["assistantSeikaEffects"],
            json!({"speed":1.1,"volume":0})
        );
        assert_eq!(
            portable["mascot"]["characters"]["tsumugi"]["enabled"],
            false
        );
        for (id, backend) in CHARACTERS.into_iter().zip(ENGINES.into_iter().cycle()) {
            assert_eq!(portable["mascot"]["characters"][id]["ttsBackend"], backend);
        }
        for key in ["assistantSeikaUrl", "assistantSeikaUsername", "bouyomiPath"] {
            assert!(
                portable["tts"]["options"].get(key).is_none(),
                "{key}: {portable}"
            );
        }
        assert!(portable["credentials"]
            .get("assistantSeikaPassword")
            .is_none());
        let data = portable.to_string();
        for private in [
            &source.seika.url,
            "source-private-user",
            "source-private-bouyomi.exe",
        ] {
            assert!(!data.contains(private));
        }
    }

    for restore in [false, true] {
        let (_launcher, launch_path) = bouyomi_launch_path("local-bouyomi.exe");
        let local = Fixture::new("webSpeech", |cfg| {
            cfg["tts"]["options"]["assistantSeikaUsername"] = json!("local-user");
            cfg["credentials"]["assistantSeikaPassword"] = json!("local-secret");
            cfg["tts"]["options"]["bouyomiPath"] = json!(launch_path);
            cfg["tts"]["options"]["bouyomiLaunchElevated"] = json!(true);
        })
        .await;
        let mut incoming = if restore {
            archived.clone()
        } else {
            exported.clone()
        };
        incoming["tts"]["options"]["assistantSeikaUrl"] = json!("http://127.0.0.1:31999");
        incoming["tts"]["options"]["assistantSeikaUsername"] = json!("foreign-user");
        incoming["credentials"]["assistantSeikaPassword"] = json!("foreign-secret");
        incoming["tts"]["options"]["bouyomiPath"] = json!("foreign-bouyomi.exe");
        incoming["tts"]["options"]["bouyomiLaunchElevated"] = json!(false);
        incoming["tts"]["options"]["bouyomiHost"] = json!("127.0.0.1");
        incoming["tts"]["options"]["bouyomiPort"] = json!(local.bouyomi.port);
        let result = if restore {
            local.app.restore_zip(&zip_config(&incoming)).await.unwrap()
        } else {
            local.app.import_config(incoming.clone()).await.unwrap()
        };
        local.app.settle_io().await;
        assert_eq!(local.bouyomi.connections(), usize::from(restore));
        let options = &result["config"]["tts"]["options"];
        assert_eq!(options["assistantSeikaUrl"], local.seika.url);
        assert_eq!(options["assistantSeikaUsername"], "local-user");
        assert_eq!(options["bouyomiPath"], launch_path);
        assert_eq!(options["bouyomiLaunchElevated"], true);
        assert_eq!(
            local.app.disk_config().await["credentials"]["assistantSeikaPassword"],
            "local-secret"
        );
        assert_eq!(options["assistantSeikaCid"], 0);
        for (id, backend) in CHARACTERS.into_iter().zip(ENGINES.into_iter().cycle()) {
            assert_eq!(
                result["config"]["mascot"]["characters"][id]["ttsBackend"],
                backend
            );
        }
        assert_eq!(
            result["config"]["mascot"]["characters"]["tsumugi"]["enabled"],
            false
        );

        if !restore {
            const WARNING: &str = "棒読みちゃんは自動では起動しません。";
            assert!(result["warnings"].to_string().contains(WARNING));
            assert!(
                !local.app.import_config(incoming.clone()).await.unwrap()["warnings"]
                    .to_string()
                    .contains(WARNING)
            );
            incoming["tts"]["backend"] = json!("none");
            assert!(
                !local.app.import_config(incoming.clone()).await.unwrap()["warnings"]
                    .to_string()
                    .contains(WARNING)
            );
            incoming["tts"]["backend"] = json!("voicevox");
            assert!(
                local.app.import_config(incoming.clone()).await.unwrap()["warnings"]
                    .to_string()
                    .contains(WARNING)
            );
        }

        for id in CHARACTERS {
            incoming["mascot"]["characters"][id]
                .as_object_mut()
                .unwrap()
                .remove("ttsBackend");
        }
        let legacy = if restore {
            local.app.restore_zip(&zip_config(&incoming)).await.unwrap()
        } else {
            local.app.import_config(incoming).await.unwrap()
        };
        for id in CHARACTERS {
            assert!(legacy["config"]["mascot"]["characters"][id]
                .get("ttsBackend")
                .is_none());
        }
    }
}

#[tokio::test]
async fn added_mascots_use_each_backend_and_only_voicevox_uses_character_ids() {
    let f = Fixture::new("webSpeech", |cfg| {
        for &id in &CHARACTERS[4..] {
            assign(cfg, id, true, "voicevox");
        }
    })
    .await;
    for (index, &id) in CHARACTERS[4..].iter().enumerate() {
        f.say(index, DEFAULT_CHANNEL, TEXT).await;
        assert_eq!(f.app.last_assignment().await.as_deref(), Some(id));
        vox_calls(&f.vox, [29, 107, 20, 10][index], TEXT);
        f.wav(&f.vox);
        f.drain_wav().await;
        f.quiet();
    }
    f.vox.fail_next(StatusCode::SERVICE_UNAVAILABLE);
    f.say(3, DEFAULT_CHANNEL, TEXT).await;
    assert_eq!(f.vox.take().len(), 1);
    assert_eq!(f.app.last_assignment().await.as_deref(), Some("hau"));
    f.web(TEXT, "global-voice");

    for backend in [
        "voicevox",
        "aivisSpeech",
        "assistantSeika",
        "bouyomi",
        "webSpeech",
    ] {
        save(&f.app, |cfg| {
            let aivis = backend == "aivisSpeech";
            cfg["tts"]["options"]["voicevoxEngine"] =
                json!(if aivis { backend } else { "voicevox" });
            cfg["tts"]["options"]["voicevoxSpeaker"] = json!(10101);
            for &id in &CHARACTERS[4..] {
                assign(cfg, id, true, if aivis { "voicevox" } else { backend });
                cfg["mascot"]["characters"][id]["voicevoxSpeakerId"] = json!(0);
            }
        })
        .await;
        for (index, &id) in CHARACTERS[4..].iter().enumerate() {
            f.say(index, DEFAULT_CHANNEL, TEXT).await;
            assert_eq!(f.app.last_assignment().await.as_deref(), Some(id));
            match backend {
                "voicevox" | "aivisSpeech" => {
                    vox_calls(&f.vox, if backend == "voicevox" { 0 } else { 10101 }, TEXT);
                    f.wav(&f.vox);
                    f.drain_wav().await;
                }
                "assistantSeika" => {
                    seika_calls(&f.seika, 14, TEXT);
                    f.wav(&f.seika);
                    f.drain_wav().await;
                    f.say(index, OVERRIDE_CHANNEL, TEXT).await;
                    seika_calls(&f.seika, 12, TEXT);
                    f.wav(&f.seika);
                    f.drain_wav().await;
                    f.listener(json!({"assistantSeikaCid":0})).await;
                    f.say(index, OVERRIDE_CHANNEL, TEXT).await;
                    seika_calls(&f.seika, 0, TEXT);
                    f.wav(&f.seika);
                    f.drain_wav().await;
                    f.listener(Value::Null).await;
                }
                "bouyomi" => talk(&f.bouyomi, 1, TEXT),
                "webSpeech" => f.web(TEXT, "global-voice"),
                _ => unreachable!(),
            }
            f.quiet();
        }
    }
}
