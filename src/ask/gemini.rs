//! The Gemini API: a short text answer (`generateContent`) for Alice's voice, and a spoken
//! answer over the Live API (a WebSocket) whose speech arrives while it is generated.
//! Failures are sorted by what they mean for the key pool: a limit, a refused key, a model that
//! is not there, or a passing trouble worth trying again with the next candidate.
use super::keys::Limit;
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::{client::generate_key, derive_accept_key},
        protocol::{Role, WebSocketConfig},
    },
};

pub const DEFAULT_API: &str = "https://generativelanguage.googleapis.com";
pub const DEFAULT_LIVE: &str = "wss://generativelanguage.googleapis.com";
const LIVE_PATH: &str =
    "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
/// The Live API speaks s16le mono at this rate.
pub const SPEECH_RATE: u32 = 24_000;

/// Connect, upgrade and set up a Live session.
const OPEN_TIMEOUT: Duration = Duration::from_secs(8);
/// Until the first part of the answer.
const FIRST_TIMEOUT: Duration = Duration::from_secs(10);
/// Between two parts of the answer.
const NEXT_TIMEOUT: Duration = Duration::from_secs(12);
/// The whole spoken answer.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(150);
/// A text answer.
const TEXT_TIMEOUT: Duration = Duration::from_secs(12);

/// What a failed request means for the key and the model it used.
#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    /// A limit: the key (with this model) waits; `retry` if Google said how long.
    Limit {
        limit: Limit,
        retry: Option<Duration>,
        detail: String,
    },
    /// The key itself is not accepted (`Invalid`) or refused (`Denied`): every model.
    Key { limit: Limit, detail: String },
    /// This model is not available (with this key).
    Model(String),
    /// Network trouble, a timeout, a server error: the next candidate may well work.
    Passing(String),
    /// The question itself was refused (safety): another key would not help.
    Refused(String),
}

impl Failure {
    pub fn detail(&self) -> &str {
        match self {
            Failure::Limit { detail, .. } | Failure::Key { detail, .. } => detail,
            Failure::Model(d) | Failure::Passing(d) | Failure::Refused(d) => d,
        }
    }
}

/// Cuts and flattens Google's message for logs and owners; never carries the key.
fn short(text: &str, key: &str) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let flat = if key.is_empty() {
        flat
    } else {
        flat.replace(key, "…")
    };
    flat.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(200)
        .collect()
}

/// "35s" or "1.5s" → a duration.
fn parse_delay(text: &str) -> Option<Duration> {
    let seconds: f64 = text.strip_suffix('s')?.parse().ok()?;
    (seconds.is_finite() && seconds >= 0.0).then(|| Duration::from_secs_f64(seconds.min(86_400.0)))
}

/// A limit named by Google's text alone (a Live API close reason carries no details).
fn limit_from_text(text: &str) -> Limit {
    let lower = text.to_lowercase();
    if lower.contains("perday") || lower.contains("per day") || lower.contains("daily") {
        Limit::Day
    } else if lower.contains("perminute") || lower.contains("per minute") {
        Limit::Minute
    } else {
        Limit::Quota
    }
}

/// Sorts a text-only refusal (a Live close reason, an error message without details).
pub fn classify_text(text: &str, key: &str) -> Failure {
    let detail = short(text, key);
    let lower = text.to_lowercase();
    if lower.contains("api key not valid")
        || lower.contains("api_key_invalid")
        || lower.contains("api key expired")
    {
        Failure::Key {
            limit: Limit::Invalid,
            detail,
        }
    } else if lower.contains("quota")
        || lower.contains("resource_exhausted")
        || lower.contains("rate limit")
    {
        Failure::Limit {
            limit: limit_from_text(text),
            retry: None,
            detail,
        }
    } else if lower.contains("permission")
        || lower.contains("denied")
        || lower.contains("location is not supported")
        || lower.contains("leaked")
        || lower.contains("has not been used in project")
    {
        Failure::Key {
            limit: Limit::Denied,
            detail,
        }
    } else if lower.contains("not found")
        || lower.contains("is not supported")
        || lower.contains("unsupported")
        || lower.contains("invalid argument")
    {
        Failure::Model(detail)
    } else {
        Failure::Passing(detail)
    }
}

/// Sorts an HTTP error of the Gemini API by its status and Google's error details.
pub fn classify(status: u16, body: &str, key: &str) -> Failure {
    let error: Value = serde_json::from_str::<Value>(body)
        .ok()
        .map(|v| v["error"].clone())
        .unwrap_or(Value::Null);
    let message = error["message"].as_str().unwrap_or(body);
    let detail = short(message, key);
    let details = error["details"].as_array().cloned().unwrap_or_default();
    let reason = details
        .iter()
        .find_map(|d| d["reason"].as_str())
        .unwrap_or("");
    match status {
        429 => {
            let violations: Vec<&Value> = details
                .iter()
                .filter_map(|d| d["violations"].as_array())
                .flatten()
                .collect();
            let ids: String = violations
                .iter()
                .filter_map(|v| v["quotaId"].as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let retry = details
                .iter()
                .find_map(|d| d["retryDelay"].as_str())
                .and_then(parse_delay);
            // A free tier without this model shows a limit of 0: it is just not there.
            if violations
                .iter()
                .any(|v| v["quotaValue"].as_str() == Some("0"))
            {
                return Failure::Model(detail);
            }
            let limit = if ids.is_empty() {
                match retry {
                    Some(r) if r <= Duration::from_secs(120) => Limit::Minute,
                    _ => limit_from_text(message),
                }
            } else {
                limit_from_text(&ids)
            };
            Failure::Limit {
                limit,
                retry,
                detail,
            }
        }
        400 if reason == "API_KEY_INVALID"
            || message.to_lowercase().contains("api key not valid") =>
        {
            Failure::Key {
                limit: Limit::Invalid,
                detail,
            }
        }
        401 => Failure::Key {
            limit: Limit::Invalid,
            detail,
        },
        400 if message.to_lowercase().contains("location is not supported") => Failure::Key {
            limit: Limit::Denied,
            detail,
        },
        403 => Failure::Key {
            limit: Limit::Denied,
            detail,
        },
        400 | 404 => Failure::Model(detail),
        408 | 500..=599 => Failure::Passing(detail),
        _ => Failure::Passing(format!("HTTP {status}: {detail}")),
    }
}

/// One earlier exchange, so a follow-up ("а на ракете?") has its context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub question: String,
    pub answer: String,
}

fn contents(history: &[Turn], question: &str) -> Vec<Value> {
    let mut turns = Vec::new();
    for turn in history {
        turns.push(json!({"role": "user", "parts": [{"text": turn.question}]}));
        if !turn.answer.is_empty() {
            turns.push(json!({"role": "model", "parts": [{"text": turn.answer}]}));
        }
    }
    turns.push(json!({"role": "user", "parts": [{"text": question}]}));
    turns
}

/// Google Search as a tool the model may use; Google runs the search itself.
fn search_tools() -> Value {
    json!([{"googleSearch": {}}])
}

/// The `generateContent` request for a short text answer; `search`: Google Search is allowed.
fn text_request(
    model: &str,
    system: &str,
    history: &[Turn],
    question: &str,
    search: bool,
) -> Value {
    let mut config = json!({"maxOutputTokens": 400});
    // Little thinking for a quick answer; 3.8 Flash takes low, medium or high.
    if model.starts_with("gemini-3.8-flash") {
        config["thinkingConfig"] = json!({"thinkingLevel": "low"});
    }
    let mut request = json!({
        "systemInstruction": {"parts": [{"text": system}]},
        "contents": contents(history, question),
        "generationConfig": config,
    });
    if search {
        request["tools"] = search_tools();
    }
    request
}

/// The answer's text from a `generateContent` reply.
fn text_of(reply: &Value) -> Result<String, Failure> {
    if let Some(reason) = reply["promptFeedback"]["blockReason"].as_str() {
        return Err(Failure::Refused(format!("blocked: {reason}")));
    }
    let candidate = &reply["candidates"][0];
    let text: String = candidate["content"]["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["thought"].as_bool() != Some(true))
        .filter_map(|p| p["text"].as_str())
        .collect();
    let text = text.trim().to_owned();
    if text.is_empty() {
        let reason = candidate["finishReason"].as_str().unwrap_or("empty");
        return Err(
            if matches!(
                reason,
                "SAFETY" | "PROHIBITED_CONTENT" | "BLOCKLIST" | "SPII"
            ) {
                Failure::Refused(format!("blocked: {reason}"))
            } else {
                Failure::Passing(format!("no answer ({reason})"))
            },
        );
    }
    Ok(text)
}

/// A short text answer from `model`; `search`: it may search Google.
#[allow(clippy::too_many_arguments)]
pub async fn text(
    http: &reqwest::Client,
    api: &str,
    key: &str,
    model: &str,
    system: &str,
    history: &[Turn],
    question: &str,
    search: bool,
) -> Result<String, Failure> {
    let url = format!(
        "{}/v1beta/models/{model}:generateContent",
        api.trim_end_matches('/')
    );
    let exchange = async {
        let response = http
            .post(&url)
            .header("x-goog-api-key", key)
            .json(&text_request(model, system, history, question, search))
            .send()
            .await
            .map_err(|e| Failure::Passing(short(&e.to_string(), key)))?;
        let status = response.status().as_u16();
        let body = response
            .text()
            .await
            .map_err(|e| Failure::Passing(short(&e.to_string(), key)))?;
        if status != 200 {
            return Err(classify(status, &body, key));
        }
        let reply: Value =
            serde_json::from_str(&body).map_err(|e| Failure::Passing(format!("reply: {e}")))?;
        if searched(&reply["candidates"][0]) {
            eprintln!("ask: {model} searched Google");
        }
        text_of(&reply)
    };
    tokio::time::timeout(TEXT_TIMEOUT, exchange)
        .await
        .map_err(|_| Failure::Passing("no answer in time".into()))?
}

/// Does this key work at all? Lists one model: free, and spends no generation quota.
pub async fn check_key(http: &reqwest::Client, api: &str, key: &str) -> Result<(), Failure> {
    let url = format!("{}/v1beta/models?pageSize=1", api.trim_end_matches('/'));
    let exchange = async {
        let response = http
            .get(&url)
            .header("x-goog-api-key", key)
            .send()
            .await
            .map_err(|e| Failure::Passing(short(&e.to_string(), key)))?;
        let status = response.status().as_u16();
        if status == 200 {
            return Ok(());
        }
        let body = response.text().await.unwrap_or_default();
        Err(classify(status, &body, key))
    };
    tokio::time::timeout(Duration::from_secs(10), exchange)
        .await
        .map_err(|_| Failure::Passing("no answer in time".into()))?
}

/// Models with Gemini 4's voice library (Russian voices among them); older Live models know
/// only the 30 classic voices and quietly swap an unknown name for their own default.
pub fn knows_library_voices(model: &str) -> bool {
    model.starts_with("gemini-4")
}

/// Did Google Search run for this answer? Its results come with grounding metadata.
fn searched(content: &Value) -> bool {
    content["groundingMetadata"].is_object()
}

/// The `setup` message of a Live session: speech only, the voice, the instructions, the
/// transcript of what is said (for the copy in Telegram and for the next question's context),
/// and Google Search when `search`.
fn live_setup(model: &str, voice: &str, system: &str, search: bool) -> Value {
    let mut speech = json!({"voiceConfig": {"prebuiltVoiceConfig": {"voiceName": voice}}});
    // Without a language Gemini 4 conditions its voices on American English.
    if knows_library_voices(model) {
        speech["languageCode"] = json!("ru-RU");
    }
    let mut setup = json!({"setup": {
        "model": format!("models/{model}"),
        "generationConfig": {"responseModalities": ["AUDIO"], "speechConfig": speech},
        "systemInstruction": {"parts": [{"text": system}]},
        "outputAudioTranscription": {},
    }});
    if search {
        setup["setup"]["tools"] = search_tools();
    }
    setup
}

/// What one server message of a Live session carries.
#[derive(Debug, Default, PartialEq)]
struct Part {
    setup_done: bool,
    speech: Vec<Vec<u8>>,
    words: String,
    done: bool,
    /// Google Search ran: grounding metadata, or the search's code in the model's turn.
    searched: bool,
}

fn read_part(message: &Value) -> Part {
    let mut part = Part {
        setup_done: message.get("setupComplete").is_some(),
        ..Part::default()
    };
    let content = &message["serverContent"];
    for p in content["modelTurn"]["parts"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if let Some(data) = p["inlineData"]["data"].as_str()
            && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data)
            && !bytes.is_empty()
        {
            part.speech.push(bytes);
        }
    }
    let transcript = content["outputTranscription"]["text"]
        .as_str()
        .or_else(|| message["outputTranscription"]["text"].as_str());
    if let Some(text) = transcript {
        part.words.push_str(text);
    }
    part.done = content["turnComplete"].as_bool() == Some(true)
        || content["interrupted"].as_bool() == Some(true);
    part.searched = shows_search(message);
    part
}

/// Does a Live message show a Google Search anywhere in it: grounding metadata, or the
/// search's code in the model's turn? Where Google puts them is not pinned down; speech is
/// not looked into.
fn shows_search(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(name, inner)| {
            name == "groundingMetadata"
                || name == "executableCode"
                || (name != "inlineData" && shows_search(inner))
        }),
        Value::Array(items) => items.iter().any(shows_search),
        _ => false,
    }
}

/// An open Live session with one model, voice and set of instructions.
pub struct Live {
    socket: WebSocketStream<reqwest::Upgraded>,
    key: String,
    pub model: String,
    /// Opened with Google Search.
    pub search: bool,
}

impl Live {
    /// Connects, upgrades to a WebSocket over the same client (so TLS is reqwest's) and sets
    /// the session up; ready for a question once Google confirms the setup.
    pub async fn open(
        http: &reqwest::Client,
        live: &str,
        key: &str,
        model: &str,
        voice: &str,
        system: &str,
        search: bool,
    ) -> Result<Live, Failure> {
        tokio::time::timeout(
            OPEN_TIMEOUT,
            Self::open_now(http, live, key, model, voice, system, search),
        )
        .await
        .map_err(|_| Failure::Passing("Live: no setup in time".into()))?
    }

    async fn open_now(
        http: &reqwest::Client,
        live: &str,
        key: &str,
        model: &str,
        voice: &str,
        system: &str,
        search: bool,
    ) -> Result<Live, Failure> {
        let base = live
            .trim_end_matches('/')
            .replacen("wss://", "https://", 1)
            .replacen("ws://", "http://", 1);
        let nonce = generate_key();
        let response = http
            .get(format!("{base}{LIVE_PATH}"))
            .query(&[("key", key)])
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", &nonce)
            .send()
            .await
            .map_err(|e| Failure::Passing(short(&format!("Live: {}", e.without_url()), key)))?;
        let status = response.status().as_u16();
        if status != 101 {
            let body = response.text().await.unwrap_or_default();
            return Err(classify(status, &body, key));
        }
        let accept = response
            .headers()
            .get("sec-websocket-accept")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if accept != derive_accept_key(nonce.as_bytes()) {
            return Err(Failure::Passing(
                "Live: a broken WebSocket handshake".into(),
            ));
        }
        let upgraded = response
            .upgrade()
            .await
            .map_err(|e| Failure::Passing(short(&format!("Live: {}", e.without_url()), key)))?;
        let mut config = WebSocketConfig::default();
        config.max_message_size = Some(16 << 20);
        config.max_frame_size = Some(16 << 20);
        let socket = WebSocketStream::from_raw_socket(upgraded, Role::Client, Some(config)).await;
        let mut live = Live {
            socket,
            key: key.to_owned(),
            model: model.to_owned(),
            search,
        };
        live.send(&live_setup(model, voice, system, search)).await?;
        loop {
            let part = live.next(OPEN_TIMEOUT).await?;
            if part.setup_done {
                return Ok(live);
            }
        }
    }

    async fn send(&mut self, value: &Value) -> Result<(), Failure> {
        self.socket
            .send(Message::Text(value.to_string().into()))
            .await
            .map_err(|e| Failure::Passing(short(&format!("Live: {e}"), &self.key)))
    }

    /// The next server message that means something, within `limit`.
    async fn next(&mut self, limit: Duration) -> Result<Part, Failure> {
        loop {
            let message = tokio::time::timeout(limit, self.socket.next())
                .await
                .map_err(|_| Failure::Passing("Live: no answer in time".into()))?;
            let text = match message {
                Some(Ok(Message::Text(text))) => text.to_string(),
                // Google sends its JSON in binary frames as well.
                Some(Ok(Message::Binary(bytes))) => String::from_utf8_lossy(&bytes).into_owned(),
                Some(Ok(Message::Close(frame))) => {
                    let reason = frame.map(|f| f.reason.to_string()).unwrap_or_default();
                    return Err(if reason.is_empty() {
                        Failure::Passing("Live: the session was closed".into())
                    } else {
                        classify_text(&reason, &self.key)
                    });
                }
                Some(Ok(_)) => continue,
                Some(Err(e)) => {
                    return Err(Failure::Passing(short(&format!("Live: {e}"), &self.key)));
                }
                None => return Err(Failure::Passing("Live: the session ended".into())),
            };
            let Ok(value) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if let Some(error) = value.get("error") {
                let message = error["message"].as_str().unwrap_or("error");
                return Err(classify_text(message, &self.key));
            }
            return Ok(read_part(&value));
        }
    }

    /// Asks `question` after `history` and passes the speech on as it comes (raw s16le mono at
    /// `SPEECH_RATE`); the answer's words once it is complete. Nothing sent yet when it fails
    /// before the first speech, so the caller may try the next candidate.
    pub async fn ask(
        &mut self,
        history: &[Turn],
        question: &str,
        speech: &mpsc::UnboundedSender<Vec<u8>>,
    ) -> Result<Answer, Failure> {
        let turn =
            json!({"clientContent": {"turns": contents(history, question), "turnComplete": true}});
        self.send(&turn).await?;
        let started = tokio::time::Instant::now();
        let mut answer = Answer::default();
        loop {
            if started.elapsed() > ANSWER_TIMEOUT {
                return Err(Failure::Passing("Live: the answer takes too long".into()));
            }
            let limit = if answer.bytes == 0 {
                FIRST_TIMEOUT
            } else {
                NEXT_TIMEOUT
            };
            let part = match self.next(limit).await {
                Ok(part) => part,
                // Cut off after some speech: keep what was said rather than fail the answer.
                Err(e) if answer.bytes > 0 => {
                    eprintln!("ask: the answer broke off: {}", e.detail());
                    answer.cut = true;
                    return Ok(answer);
                }
                Err(e) => return Err(e),
            };
            for chunk in part.speech {
                answer.first.get_or_insert_with(tokio::time::Instant::now);
                answer.bytes += chunk.len();
                if speech.send(chunk).is_err() {
                    // The speaker gave up on it (cut short): no use generating the rest.
                    answer.cut = true;
                    return Ok(answer);
                }
            }
            answer.words.push_str(&part.words);
            if part.searched && !answer.searched {
                answer.searched = true;
                eprintln!("ask: {} searched Google", self.model);
            }
            if part.done {
                if answer.bytes == 0 {
                    return Err(Failure::Passing("Live: an answer without speech".into()));
                }
                return Ok(answer);
            }
        }
    }

    pub async fn close(mut self) {
        let _ = tokio::time::timeout(Duration::from_millis(500), self.socket.close(None)).await;
    }
}

/// A spoken answer.
#[derive(Debug, Default)]
pub struct Answer {
    /// What was said, as Google transcribed it.
    pub words: String,
    /// Bytes of speech passed on.
    pub bytes: usize,
    /// It broke off or the speaker cut it short.
    pub cut: bool,
    /// When the first speech arrived.
    pub first: Option<tokio::time::Instant>,
    /// Google Search ran for it.
    pub searched: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "AIzaSyA-aaaaaaaaaaaaaaaaaaaaaaaaaaaaa01";

    #[test]
    fn limits_are_told_apart() {
        let daily = r#"{"error":{"code":429,"message":"You exceeded your current quota.","status":"RESOURCE_EXHAUSTED","details":[
            {"@type":"type.googleapis.com/google.rpc.QuotaFailure","violations":[{"quotaMetric":"generativelanguage.googleapis.com/generate_content_free_tier_requests","quotaId":"GenerateRequestsPerDayPerProjectPerModel-FreeTier","quotaValue":"250"}]},
            {"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"35s"}]}}"#;
        assert!(
            matches!(classify(429, daily, KEY), Failure::Limit { limit: Limit::Day, retry: Some(r), .. } if r == Duration::from_secs(35))
        );
        let minute = daily.replace("PerDay", "PerMinute");
        assert!(matches!(
            classify(429, &minute, KEY),
            Failure::Limit {
                limit: Limit::Minute,
                ..
            }
        ));
        // No quota id: a short retry delay means the per-minute limit.
        let bare = r#"{"error":{"code":429,"message":"Resource exhausted","details":[{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"7.5s"}]}}"#;
        assert!(
            matches!(classify(429, bare, KEY), Failure::Limit { limit: Limit::Minute, retry: Some(r), .. } if r == Duration::from_millis(7500))
        );
        assert!(matches!(
            classify(429, "Too many requests", KEY),
            Failure::Limit {
                limit: Limit::Quota,
                retry: None,
                ..
            }
        ));
        // A limit of 0: the free tier has no such model.
        let zero = daily.replace("\"250\"", "\"0\"");
        assert!(matches!(classify(429, &zero, KEY), Failure::Model(_)));
    }

    #[test]
    fn refused_keys_and_missing_models_are_told_apart() {
        let invalid = r#"{"error":{"code":400,"message":"API key not valid. Please pass a valid API key.","status":"INVALID_ARGUMENT","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"API_KEY_INVALID"}]}}"#;
        assert!(matches!(
            classify(400, invalid, KEY),
            Failure::Key {
                limit: Limit::Invalid,
                ..
            }
        ));
        assert!(matches!(
            classify(
                403,
                r#"{"error":{"message":"Generative Language API has not been used in project 1 before or it is disabled."}}"#,
                KEY
            ),
            Failure::Key {
                limit: Limit::Denied,
                ..
            }
        ));
        assert!(matches!(
            classify(
                400,
                r#"{"error":{"message":"User location is not supported for the API use."}}"#,
                KEY
            ),
            Failure::Key {
                limit: Limit::Denied,
                ..
            }
        ));
        assert!(matches!(
            classify(
                404,
                r#"{"error":{"message":"models/gemini-9 is not found"}}"#,
                KEY
            ),
            Failure::Model(_)
        ));
        assert!(matches!(
            classify(503, "overloaded", KEY),
            Failure::Passing(_)
        ));
        // The key never shows in a detail.
        let echoed = format!(r#"{{"error":{{"message":"bad key {KEY}"}}}}"#);
        assert!(!classify(400, &echoed, KEY).detail().contains(KEY));
        // Live close reasons have only text.
        assert!(matches!(
            classify_text(
                "You exceeded your current quota, please check your plan and billing details.",
                KEY
            ),
            Failure::Limit {
                limit: Limit::Quota,
                ..
            }
        ));
        assert!(matches!(
            classify_text("Quota exceeded for metric requests per day", KEY),
            Failure::Limit {
                limit: Limit::Day,
                ..
            }
        ));
        assert!(matches!(
            classify_text("API key not valid. Please pass a valid API key.", KEY),
            Failure::Key {
                limit: Limit::Invalid,
                ..
            }
        ));
        assert!(matches!(
            classify_text(
                "models/gemini-4-live is not found for API version v1beta",
                KEY
            ),
            Failure::Model(_)
        ));
        assert!(matches!(
            classify_text("Internal error encountered.", KEY),
            Failure::Passing(_)
        ));
    }

    #[test]
    fn google_search_is_asked_for_only_when_allowed() {
        assert!(
            text_request("gemini-3.8-flash", "", &[], "?", false)
                .get("tools")
                .is_none()
        );
        assert_eq!(
            text_request("gemini-3.8-flash", "", &[], "?", true)["tools"],
            json!([{"googleSearch": {}}])
        );
        assert!(
            live_setup("gemini-4-live", "Kore", "", false)["setup"]
                .get("tools")
                .is_none()
        );
        assert_eq!(
            live_setup("gemini-4-live", "Kore", "", true)["setup"]["tools"],
            json!([{"googleSearch": {}}])
        );
        let grounded =
            json!({"serverContent": {"groundingMetadata": {"webSearchQueries": ["погода"]}}});
        assert!(read_part(&grounded).searched);
        let code =
            json!({"serverContent": {"modelTurn": {"parts": [{"executableCode": {"code": "x"}}]}}});
        assert!(read_part(&code).searched);
        assert!(!read_part(&json!({"serverContent": {"turnComplete": true}})).searched);
        assert!(read_part(&json!({"groundingMetadata": {}, "serverContent": {}})).searched);
        let speech =
            json!({"serverContent": {"modelTurn": {"parts": [{"inlineData": {"data": "AAAA"}}]}}});
        assert!(!read_part(&speech).searched);
        assert!(searched(&json!({"groundingMetadata": {}})));
        assert!(!searched(&json!({"content": {}})));
    }

    #[test]
    fn requests_carry_history_voice_and_little_thinking() {
        let history = [Turn {
            question: "сколько до Луны".into(),
            answer: "Около трёх дней.".into(),
        }];
        let body = text_request(
            "gemini-3.8-flash",
            "коротко",
            &history,
            "а на ракете?",
            false,
        );
        assert_eq!(body["contents"].as_array().unwrap().len(), 3);
        assert_eq!(body["contents"][1]["role"], "model");
        assert_eq!(body["contents"][2]["parts"][0]["text"], "а на ракете?");
        assert_eq!(
            body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "low"
        );
        assert!(
            text_request("gemini-3.5-flash-lite", "", &[], "?", false)["generationConfig"]
                .get("thinkingConfig")
                .is_none()
        );
        let setup = live_setup("gemini-4-live", "ru-ru-podcaster-1", "коротко", false);
        assert_eq!(setup["setup"]["model"], "models/gemini-4-live");
        assert_eq!(
            setup["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]
                ["voiceName"],
            "ru-ru-podcaster-1"
        );
        assert_eq!(
            setup["setup"]["generationConfig"]["speechConfig"]["languageCode"],
            "ru-RU"
        );
        assert!(
            live_setup("gemini-3.8-live", "Kore", "", false)["setup"]["generationConfig"]["speechConfig"]
                .get("languageCode")
                .is_none()
        );
    }

    #[test]
    fn answers_are_read_from_replies_and_server_messages() {
        let reply = json!({"candidates": [{"content": {"parts": [{"text": "думаю", "thought": true}, {"text": " Около "}, {"text": "трёх дней. "}]}}]});
        assert_eq!(text_of(&reply), Ok("Около трёх дней.".into()));
        assert!(matches!(
            text_of(&json!({"promptFeedback": {"blockReason": "SAFETY"}})),
            Err(Failure::Refused(_))
        ));
        assert!(matches!(
            text_of(&json!({"candidates": [{"finishReason": "SAFETY"}]})),
            Err(Failure::Refused(_))
        ));
        assert!(matches!(
            text_of(&json!({"candidates": []})),
            Err(Failure::Passing(_))
        ));
        let audio = base64::engine::general_purpose::STANDARD.encode([1u8, 2, 3, 4]);
        let message = json!({"serverContent": {"modelTurn": {"parts": [{"inlineData": {"mimeType": "audio/pcm;rate=24000", "data": audio}}]}, "outputTranscription": {"text": "Около"}}});
        assert_eq!(
            read_part(&message),
            Part {
                speech: vec![vec![1, 2, 3, 4]],
                words: "Около".into(),
                ..Part::default()
            }
        );
        assert!(read_part(&json!({"setupComplete": {}})).setup_done);
        assert!(read_part(&json!({"serverContent": {"turnComplete": true}})).done);
        assert_eq!(
            read_part(
                &json!({"serverContent": {"modelTurn": {"parts": [{"inlineData": {"data": "%%%"}}]}}})
            ),
            Part::default()
        );
        assert_eq!(parse_delay("35s"), Some(Duration::from_secs(35)));
        assert_eq!(parse_delay("-1s"), None);
        assert_eq!(parse_delay("35"), None);
    }
}
