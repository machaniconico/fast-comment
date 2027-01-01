//! AssistantSeika のローカル HTTP API。接続先と資格情報は常に一組で照合する。
use crate::config::{AppConfig, TtsOptions};
use serde_json::{json, Value};
use std::{collections::BTreeMap, time::Duration};

pub struct Limits {
    pub connect: Duration,
    pub list: Duration,
    pub synthesis: Duration,
    pub list_bytes: usize,
    pub synthesis_bytes: usize,
}
pub const LIMITS: Limits = Limits {
    connect: Duration::from_secs(2),
    list: Duration::from_secs(5),
    synthesis: Duration::from_secs(15),
    list_bytes: 256 * 1024,
    synthesis_bytes: 16 * 1024 * 1024,
};
pub fn default_url() -> String {
    "http://localhost:7180".into()
}
pub fn legacy_url() -> String {
    "http://127.0.0.1:7180".into()
}
pub fn default_user() -> String {
    "SeikaServerUser".into()
}
pub fn origin(input: &str) -> Option<String> {
    let s = input.trim().to_ascii_lowercase();
    if s.is_empty() {
        return Some(default_url());
    }
    let s = s.strip_prefix("http://")?;
    let (host, port) = s.strip_suffix('/').unwrap_or(s).rsplit_once(':')?;
    if !matches!(host, "localhost" | "127.0.0.1" | "[::1]")
        || !port.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let port = port.parse::<std::num::NonZeroU16>().ok()?;
    Some(format!("http://{host}:{port}"))
}
// 旧ファイルの空欄は保存済みパスワードと同じ接続先を維持する。
pub fn stored_origin(input: &str) -> Option<String> {
    if input.trim().is_empty() {
        Some(legacy_url())
    } else {
        origin(input)
    }
}
pub fn username(input: &str) -> Option<String> {
    let s = input.trim();
    if input.chars().any(char::is_control) || s.contains(':') || s.len() > 128 {
        return None;
    }
    Some(if s.is_empty() {
        default_user()
    } else {
        s.into()
    })
}
pub fn valid_password(p: &str) -> bool {
    p.len() <= 1024 && !p.chars().any(char::is_control)
}
pub fn same_connection(a: &TtsOptions, b: &TtsOptions) -> bool {
    a.assistant_seika_url == b.assistant_seika_url
        && a.assistant_seika_username == b.assistant_seika_username
}
pub fn set_password(
    saved: &AppConfig,
    next: &mut AppConfig,
    input: Option<Value>,
) -> Result<(), String> {
    let old = &saved.credentials.assistant_seika_password;
    next.credentials.assistant_seika_password = match input {
        None | Some(Value::Null)
            if old.is_empty() || same_connection(&saved.tts.options, &next.tts.options) =>
        {
            old.clone()
        }
        Some(Value::String(s)) if valid_password(&s) => s,
        _ => {
            return Err("credentials.assistantSeikaPassword を再入力するか解除してください".into())
        }
    };
    Ok(())
}

pub fn message(code: &str) -> &'static str {
    match code {
        "invalidInput" => "接続先またはユーザー名を確認してください",
        "missingCredentials" => "パスワードを設定してください",
        "missingCid" => "CID を選択してください",
        "authFailed" => "認証に失敗しました。ユーザー名とパスワードを確認してください",
        "apiNotFound" => "HTTP 機能とポートを確認してください",
        "speakerNotFound" => "CID と音声製品の認識状態を確認してください",
        "timeout" => "応答がタイムアウトしました",
        "responseTooLarge" => "応答サイズが上限を超えました",
        "invalidResponse" => "話者一覧を読み取れませんでした",
        "invalidWav" => "音声データが不正です",
        "badStatus" => "HTTP エラーが返されました",
        _ => "AssistantSeika に接続できません",
    }
}
pub fn error(code: &str) -> Value {
    json!({"code":code,"message":message(code)})
}
fn transport(e: reqwest::Error) -> &'static str {
    if e.is_timeout() {
        "timeout"
    } else {
        "unavailable"
    }
}
type ResultCode<T> = Result<T, &'static str>;
fn local_client() -> ResultCode<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .no_gzip()
        .no_brotli()
        .no_zstd()
        .no_deflate()
        .connect_timeout(LIMITS.connect)
        .resolve_to_addrs(
            "localhost",
            &[
                ([127, 0, 0, 1], 0).into(),
                (std::net::Ipv6Addr::LOCALHOST, 0).into(),
            ],
        )
        .build()
        .map_err(transport)
}

pub(super) async fn reachable(origin: &str) -> bool {
    let Ok(client) = local_client() else {
        return false;
    };
    client
        .get(format!("{origin}/AVATOR2"))
        .timeout(Duration::from_millis(500))
        .send()
        .await
        .is_ok()
}

#[derive(Debug)]
pub(super) struct Failure {
    pub code: &'static str,
    pub before_headers: bool,
}
impl From<&'static str> for Failure {
    fn from(code: &'static str) -> Self {
        Self {
            code,
            before_headers: false,
        }
    }
}

async fn send_save2<F>(mut send: impl FnMut() -> F) -> reqwest::Result<reqwest::Response>
where
    F: std::future::Future<Output = reqwest::Result<reqwest::Response>>,
{
    let response = send().await?;
    if !matches!(response.status().as_u16(), 408 | 500 | 503) {
        return Ok(response);
    }
    drop(response);
    tokio::time::sleep(Duration::from_millis(250)).await;
    send().await
}

struct Connection<'a> {
    url: String,
    user: String,
    password: &'a str,
}
impl<'a> Connection<'a> {
    fn new(url: &str, user: &str, password: &'a str) -> ResultCode<Self> {
        let url = origin(url).ok_or("invalidInput")?;
        let user = username(user).ok_or("invalidInput")?;
        if !valid_password(password) {
            return Err("invalidInput");
        }
        if password.is_empty() {
            return Err("missingCredentials");
        }
        Ok(Self {
            url,
            user,
            password,
        })
    }
    async fn request(&self, post: Option<(u32, Value, bool)>) -> Result<Vec<u8>, Failure> {
        let client = local_client()?;
        let send = |req: reqwest::RequestBuilder, timeout| {
            req.header("Accept-Encoding", "identity")
                .timeout(timeout)
                .basic_auth(&self.user, Some(self.password))
                .send()
        };
        let (response, cap, missing) = match post {
            None => (
                send(client.get(format!("{}/AVATOR2", self.url)), LIMITS.list).await,
                LIMITS.list_bytes,
                "apiNotFound",
            ),
            Some((cid, body, retry)) => {
                let url = format!("{}/SAVE2/{cid}", self.url);
                let post = || send(client.post(&url).json(&body), LIMITS.synthesis);
                let response = if retry {
                    send_save2(post).await
                } else {
                    post().await
                };
                (response, LIMITS.synthesis_bytes, "speakerNotFound")
            }
        };
        let mut res = response.map_err(|e| Failure {
            before_headers: e.is_connect() || !e.is_timeout(),
            code: transport(e),
        })?;
        match res.status().as_u16() {
            200..=299 => (),
            401 | 403 => return Err("authFailed".into()),
            404 => return Err(missing.into()),
            _ => return Err("badStatus".into()),
        }
        if res.content_length().is_some_and(|n| n > cap as u64) {
            return Err("responseTooLarge".into());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(transport)? {
            if bytes.len() + chunk.len() > cap {
                return Err("responseTooLarge".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }
}
pub async fn synthesize(
    opt: &TtsOptions,
    password: &str,
    cid: Option<u32>,
    text: &str,
) -> ResultCode<super::SpeechOutput> {
    attempt(opt, password, cid, text, true)
        .await
        .map_err(|e| e.code)
}

pub(super) async fn attempt(
    opt: &TtsOptions,
    password: &str,
    cid: Option<u32>,
    text: &str,
    retry: bool,
) -> Result<super::SpeechOutput, Failure> {
    let conn = Connection::new(
        &opt.assistant_seika_url,
        &opt.assistant_seika_username,
        password,
    )?;
    let mut body = json!({"talktext":text});
    if !opt.assistant_seika_effects.is_empty() {
        body["effects"] = json!(opt.assistant_seika_effects)
    }
    let wav = conn
        .request(Some((cid.ok_or("missingCid")?, body, retry)))
        .await?;
    let peaks = super::wav::wav_amplitudes(&wav)
        .filter(|v| !v.is_empty())
        .ok_or("invalidWav")?;
    let duration = super::wav::wav_duration(&wav).ok_or("invalidWav")?;
    Ok(super::SpeechOutput::Audio {
        duration: Some(duration),
        amplitudes: Some(peaks),
        wav_base64: super::voicevox::base64_encode::encode(&wav),
    })
}
pub async fn probe(
    saved: &AppConfig,
    url: Value,
    user: Value,
    password: Option<Value>,
) -> Result<Value, Value> {
    let invalid = || error("invalidInput");
    let url = url.as_str().and_then(origin).ok_or_else(invalid)?;
    let user = user.as_str().and_then(username).ok_or_else(invalid)?;
    let opt = &saved.tts.options;
    let password = match password {
        None | Some(Value::Null) => {
            if url == opt.assistant_seika_url && user == opt.assistant_seika_username {
                saved.credentials.assistant_seika_password.clone()
            } else {
                String::new()
            }
        }
        Some(Value::String(s)) => s,
        _ => return Err(invalid()),
    };
    let conn = Connection::new(&url, &user, &password).map_err(error)?;
    list(&conn).await.map_err(error)
}

pub(super) async fn ready(opt: &TtsOptions, password: &str, cid: u32) -> ResultCode<bool> {
    let conn = Connection::new(
        &opt.assistant_seika_url,
        &opt.assistant_seika_username,
        password,
    )?;
    let result = list(&conn).await?;
    Ok(result["speakers"]
        .as_array()
        .is_some_and(|rows| rows.iter().any(|row| row["cid"] == cid)))
}

async fn list(conn: &Connection<'_>) -> ResultCode<Value> {
    let bytes = conn.request(None).await.map_err(|e| e.code)?;
    let root: Value = serde_json::from_slice(&bytes).map_err(|_| "invalidResponse")?;
    speakers(&root, conn).ok_or("invalidResponse")
}
fn decimal(s: &str) -> Option<u32> {
    s.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| s.parse().ok())
        .flatten()
}
fn speakers(root: &Value, conn: &Connection) -> Option<Value> {
    let data = root
        .get("avators")
        .or_else(|| root.get("avatars"))
        .unwrap_or(root);
    let rows: Vec<_> = match data {
        Value::Array(a) => a.iter().map(|v| (None, v)).collect(),
        Value::Object(o) => o
            .iter()
            .collect::<BTreeMap<_, _>>()
            .into_iter()
            // CID でないキーの行は、中に cid があっても話者にしない(件数には残し、全滅なら未対応の応答)
            .map(|(k, v)| match decimal(k) {
                Some(cid) => (Some(cid), v),
                None => (None, &Value::Null),
            })
            .collect(),
        _ => return None,
    };
    let encoded = super::voicevox::base64_encode::encode(
        format!("{}:{}", conn.user, conn.password).as_bytes(),
    );
    let clean = |value: &Value| -> Option<String> {
        let s: String = value
            .as_str()?
            .chars()
            .filter(|c| !c.is_control())
            .collect();
        let s = s.trim();
        if s.is_empty()
            || [conn.password, conn.password.trim(), &encoded, &conn.url]
                .iter()
                .any(|p| !p.is_empty() && s.contains(*p))
        {
            return None;
        }
        Some(s.chars().take(128).collect())
    };
    let mut out = BTreeMap::new();
    for &(key, row) in &rows {
        if !row.is_object() {
            continue;
        }
        let cid = match row.get("cid") {
            None => key,
            Some(Value::String(s)) => decimal(s),
            Some(n) => n.as_u64().and_then(|n| n.try_into().ok()),
        };
        if let Some(cid) = cid {
            out.entry(cid).or_insert_with(||json!({"cid":cid,"name":clean(&row["name"]).unwrap_or_else(||format!("CID {cid}")),"prod":clean(&row["prod"])}));
        }
    }
    if !rows.is_empty() && out.is_empty() {
        return None;
    }
    Some(json!({"speakers":out.into_values().take(1024).collect::<Vec<_>>()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    // 途中で pause するとタイマーのミリ秒境界への切り上げが入る。
    #[tokio::test(start_paused = true)]
    async fn save2_waits_250ms_and_returns_the_second_response_without_further_retries() {
        for second in [200_u16, 503, 401] {
            let start = tokio::time::Instant::now();
            let mut calls = Vec::new();
            let response = send_save2(|| {
                calls.push(start.elapsed());
                let status = match calls.len() {
                    1 => 500,
                    2 => second,
                    _ => panic!("unexpected third SAVE2"),
                };
                let response = axum::http::Response::builder()
                    .status(status)
                    .body(Vec::<u8>::new())
                    .unwrap();
                std::future::ready(Ok(response.into()))
            })
            .await
            .unwrap();
            assert_eq!(response.status().as_u16(), second);
            assert_eq!(calls, [Duration::ZERO, Duration::from_millis(250)]);
        }
    }

    #[tokio::test]
    async fn only_transport_before_headers_is_recoverable() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for phase in ["disconnect", "headers", "body"] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut opt = TtsOptions::default();
            opt.assistant_seika_url = format!("http://{}", listener.local_addr().unwrap());
            let call =
                tokio::spawn(async move { attempt(&opt, "test", Some(0), "text", true).await });
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0; 4096];
            assert!(socket.read(&mut buf).await.unwrap() > 0);
            if phase == "disconnect" {
                drop(socket);
                let e = call.await.unwrap().err().unwrap();
                assert_eq!(e.code, "unavailable");
                assert!(e.before_headers);
                continue;
            }
            if phase == "body" {
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 128\r\n\r\nshort")
                    .await
                    .unwrap();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            tokio::time::pause();
            tokio::time::advance(LIMITS.synthesis).await;
            let e = call.await.unwrap().err().unwrap();
            assert_eq!(e.code, "timeout");
            assert!(!e.before_headers);
            tokio::time::resume();
        }
    }

    fn parse(root: Value) -> Option<Value> {
        let conn = Connection::new(&default_url(), &default_user(), "test-password").unwrap();
        speakers(&root, &conn)
    }

    // probe は None を invalidResponse に変換する
    #[test]
    fn object_without_any_cid_key_is_rejected() {
        for map in [
            json!({"metadata":{"cid":7}}),
            json!({"metadata":{"cid":7},"status":{"cid":"8"}}),
            json!({"4294967296":{"cid":7}}),
            json!({"":{"cid":7}}),
        ] {
            assert_eq!(parse(map.clone()), None, "{map}");
            assert_eq!(parse(json!({"avators":map})), None, "avators {map}");
            assert_eq!(parse(json!({"avatars":map})), None, "avatars {map}");
        }
    }

    #[test]
    fn non_cid_key_row_in_cid_map_is_never_a_speaker() {
        assert_eq!(
            parse(json!({"7":{"name":"話者"},"metadata":{"cid":8}})),
            Some(json!({"speakers":[{"cid":7,"name":"話者","prod":null}]}))
        );
    }

    #[test]
    fn cid_map_and_empty_object_are_accepted() {
        assert_eq!(
            parse(json!({"7":{"name":"話者"}})),
            Some(json!({"speakers":[{"cid":7,"name":"話者","prod":null}]}))
        );
        for empty in [json!({}), json!({"avators":{}})] {
            assert_eq!(parse(empty), Some(json!({"speakers":[]})));
        }
    }

    #[tokio::test]
    async fn probe_returns_invalid_response_for_unsupported_object() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buf = [0; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut buf).await.unwrap();
                assert!(n > 0);
                request.extend_from_slice(&buf[..n]);
            }
            let body = r#"{"metadata":{"cid":7}}"#;
            let res = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(res.as_bytes()).await.unwrap();
        });
        let result = probe(
            &AppConfig::default(),
            json!(url),
            json!(default_user()),
            Some(json!("test-password")),
        )
        .await;
        server.await.unwrap();
        assert_eq!(result, Err(error("invalidResponse")));
    }
}
