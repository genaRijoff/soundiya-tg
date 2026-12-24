//! The web panel in the home network: the player, the queue, search, likes, playlists,
//! the wave and charts, from a phone or a computer at `http://<speaker>:8765`.
//! Off unless the owner turns it on in `/admin`; every browser signs in with the PIN the
//! owner sees there. It talks to soundiya through the bot, like the chat does.
pub mod auth;
pub mod http;
pub mod logs;
pub mod settings;
pub mod station;
pub mod system;

use crate::{bot::Bot, soundiya::Entry};
use auth::Login;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    net::{IpAddr, SocketAddr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::{Instant, timeout},
};

const PAGE: &str = include_str!("page/index.html");
const STYLE: &str = include_str!("page/app.css");
const SCRIPT: &str = include_str!("page/app.js");
const THEME: &str = include_str!("page/theme.js");
const MANIFEST: &str = include_str!("page/manifest.webmanifest");
/// Inter (SIL Open Font License 1.1, `page/fonts/OFL.txt`), for the devices without Apple's font.
const FONT_CYRILLIC: &[u8] = include_bytes!("page/fonts/inter-cyrillic.woff2");
const FONT_LATIN: &[u8] = include_bytes!("page/fonts/inter-latin.woff2");

/// Browsers served at once; more wait for a free slot.
const CONNECTIONS: usize = 16;
/// The whole request must arrive within this.
const READ_WITHIN: Duration = Duration::from_secs(10);
/// Listings wait for SoundCloud (likes come in batches).
const LISTING_WITHIN: Duration = Duration::from_secs(30);
/// Likes, playlists and charts are kept this long; searches are not.
const CACHE_FOR: Duration = Duration::from_secs(5 * 60);
/// Tracks one `play` (and the wave) puts in the queue.
const QUEUE: usize = 25;
/// How often the server checks that the owner still wants it on.
const CHECK_EVERY: Duration = Duration::from_secs(2);
/// The panel's chat keeps this many lines; a question is at most this long.
const CHAT_LINES: usize = 40;
const CHAT_CHARS: usize = 300;
/// soundiya's version is asked again after this long (it runs its binary).
const SOUNDIYA_VERSION_FOR: Duration = Duration::from_secs(10 * 60);
/// Points of the tiles' small graphs.
const SPARK_POINTS: usize = 40;

/// A line of the panel's chat: the owner's question, the answer, or why there is none.
#[derive(Serialize, Clone, Debug, PartialEq)]
struct ChatLine {
    /// "me", "ai" or "err".
    who: &'static str,
    text: String,
    /// Unix time, seconds.
    at: u64,
    /// How long the answer took, ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    ms: Option<u64>,
    /// Said aloud on the speaker.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    voiced: bool,
}

/// What the panel keeps between requests.
pub struct Panel {
    pub auth: Mutex<auth::Auth>,
    cache: Mutex<HashMap<String, (Instant, String)>>,
    /// Hearts pressed lately ("sc:123", "yt:<video>"), until the listing of likes catches up.
    liked: Mutex<HashMap<String, (Instant, bool)>>,
    /// When the listing of likes was last asked for in the background, per listing.
    likes_asked: Mutex<HashMap<&'static str, Instant>>,
    /// At most two listings at a time reach soundiya.
    listings: Semaphore,
    /// The speaker's numbers for the tiles.
    station: station::Sampler,
    /// The chat on the home page, and whether a question is being answered.
    chat: Mutex<VecDeque<ChatLine>>,
    asking: AtomicBool,
    /// soundiya's version as last asked, and when.
    soundiya_version: Mutex<Option<(Instant, Option<String>)>>,
    /// «Обновления»: what GitHub said and when; soundiya's install started here.
    releases: Mutex<Option<(Instant, serde_json::Value)>>,
    job: Mutex<system::Job>,
    /// When a report last went to Telegram.
    report_sent: Mutex<Option<Instant>>,
    port: u16,
}

impl Panel {
    pub fn new(auth: auth::Auth, port: u16) -> Panel {
        Panel {
            auth: Mutex::new(auth),
            cache: Mutex::default(),
            liked: Mutex::default(),
            likes_asked: Mutex::default(),
            listings: Semaphore::new(2),
            station: station::Sampler::default(),
            chat: Mutex::default(),
            asking: AtomicBool::new(false),
            soundiya_version: Mutex::default(),
            releases: Mutex::default(),
            job: Mutex::default(),
            report_sent: Mutex::default(),
            port,
        }
    }

    /// `http://192.168.1.50:8765`: the speaker's address in the home network.
    pub fn address(&self) -> String {
        let ip = std::net::UdpSocket::bind("0.0.0.0:0")
            .and_then(|s| {
                // No packet is sent: this only asks the kernel which address it would use.
                s.connect("192.0.2.1:9")?;
                s.local_addr()
            })
            .map_or_else(|_| "<адрес колонки>".to_owned(), |a| a.ip().to_string());
        format!("http://{ip}:{}", self.port)
    }
}

/// Runs while the owner keeps the panel on; stops listening when it is turned off.
pub async fn serve(bot: Arc<Bot>) {
    let sampling = bot.clone();
    tokio::spawn(async move {
        loop {
            if sampling.panel_on() {
                sampling.panel().station.sample().await;
            }
            tokio::time::sleep(station::SAMPLE_EVERY).await;
        }
    });
    let slots = Arc::new(Semaphore::new(CONNECTIONS));
    let mut warned = false;
    loop {
        tokio::time::sleep(CHECK_EVERY).await;
        if !bot.panel_on() {
            continue;
        }
        let port = bot.panel().port;
        let listener = match TcpListener::bind(("0.0.0.0", port)).await {
            Ok(l) => l,
            Err(e) => {
                if !warned {
                    eprintln!("panel: port {port}: {e}");
                    warned = true;
                }
                tokio::time::sleep(Duration::from_secs(30)).await;
                continue;
            }
        };
        warned = false;
        eprintln!("panel: listening on port {port}");
        let mut check = tokio::time::interval(CHECK_EVERY);
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let Ok((stream, peer)) = accepted else { continue };
                    let Ok(slot) = slots.clone().acquire_owned().await else { continue };
                    let bot = bot.clone();
                    tokio::spawn(async move {
                        let _ = connection(&bot, stream, peer).await;
                        drop(slot);
                    });
                }
                _ = check.tick() => {
                    if !bot.panel_on() {
                        eprintln!("panel: turned off");
                        break;
                    }
                }
            }
        }
    }
}

async fn connection(
    bot: &Arc<Bot>,
    mut stream: TcpStream,
    peer: SocketAddr,
) -> std::io::Result<()> {
    if !http::peer_allowed(peer.ip()) {
        // Not the home network (a forwarded port, say): nothing at all.
        return Ok(());
    }
    let answer = match timeout(READ_WITHIN, read_request(&mut stream)).await {
        Ok(Ok((request, body))) => route(bot, &request, &body, peer.ip()).await,
        Ok(Err(status)) => plain(status, ""),
        Err(_) => plain("408 Request Timeout", ""),
    };
    stream.write_all(&answer).await?;
    stream.shutdown().await
}

async fn read_request(stream: &mut TcpStream) -> Result<(http::Request, Vec<u8>), &'static str> {
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let end = loop {
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|_| "400 Bad Request")?;
        if n == 0 {
            return Err("400 Bad Request");
        }
        buffer.extend_from_slice(&chunk[..n]);
        if let Some(at) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        if buffer.len() > http::MAX_HEAD {
            return Err("431 Request Header Fields Too Large");
        }
    };
    // The end may come in the same read that went past the limit.
    if end > http::MAX_HEAD {
        return Err("431 Request Header Fields Too Large");
    }
    let head = std::str::from_utf8(&buffer[..end]).map_err(|_| "400 Bad Request")?;
    let request = http::parse_head(head).map_err(|_| "400 Bad Request")?;
    if request.length > http::MAX_BODY {
        return Err("413 Content Too Large");
    }
    let mut body = buffer[end + 4..].to_vec();
    if body.len() > request.length {
        return Err("400 Bad Request");
    }
    while body.len() < request.length {
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|_| "400 Bad Request")?;
        if n == 0 {
            return Err("400 Bad Request");
        }
        body.extend_from_slice(&chunk[..n]);
        if body.len() > request.length {
            return Err("400 Bad Request");
        }
    }
    Ok((request, body))
}

fn plain(status: &str, text: &str) -> Vec<u8> {
    http::response(status, "text/plain; charset=utf-8", text.as_bytes(), "")
}
fn json(status: &str, body: &str) -> Vec<u8> {
    http::response(status, "application/json", body.as_bytes(), "")
}
fn error(status: &str, text: &str) -> Vec<u8> {
    json(status, &serde_json::json!({ "error": text }).to_string())
}

async fn route(bot: &Arc<Bot>, request: &http::Request, body: &[u8], peer: IpAddr) -> Vec<u8> {
    if !http::host_allowed(&request.host) {
        return plain("421 Misdirected Request", "");
    }
    let method = request.method.as_str();
    if method == "POST" {
        // Another site's page cannot send commands: same origin, JSON only.
        if !http::origin_allowed(request.origin.as_deref(), &request.host) {
            return error("403 Forbidden", "запрос не со страницы панели");
        }
        if !request
            .content_type
            .as_deref()
            .is_some_and(|t| t.starts_with("application/json"))
        {
            return error("415 Unsupported Media Type", "нужен JSON");
        }
    } else if method != "GET" {
        return plain("405 Method Not Allowed", "");
    }
    let panel = bot.panel();
    let signed_in = request
        .session
        .as_deref()
        .is_some_and(|s| panel.auth.lock().unwrap().session_ok(s));
    match (method, request.path.as_str()) {
        ("GET", "/") => http::response("200 OK", "text/html; charset=utf-8", PAGE.as_bytes(), ""),
        ("GET", "/app.css") => {
            http::response("200 OK", "text/css; charset=utf-8", STYLE.as_bytes(), "")
        }
        ("GET", "/app.js") => http::response(
            "200 OK",
            "text/javascript; charset=utf-8",
            SCRIPT.as_bytes(),
            "",
        ),
        ("GET", "/theme.js") => http::response(
            "200 OK",
            "text/javascript; charset=utf-8",
            THEME.as_bytes(),
            "",
        ),
        ("GET", "/manifest.webmanifest") => http::response(
            "200 OK",
            "application/manifest+json",
            MANIFEST.as_bytes(),
            "",
        ),
        ("GET", "/inter-cyrillic.woff2") => {
            http::response("200 OK", "font/woff2", FONT_CYRILLIC, "")
        }
        ("GET", "/inter-latin.woff2") => http::response("200 OK", "font/woff2", FONT_LATIN, ""),
        ("GET", "/api/me") => json(
            "200 OK",
            &serde_json::json!({ "signed_in": signed_in }).to_string(),
        ),
        ("POST", "/api/login") => login(bot, body, peer).await,
        ("POST", "/api/logout") => {
            if let Some(s) = request.session.as_deref() {
                panel.auth.lock().unwrap().logout(s);
            }
            http::response("200 OK", "application/json", b"{}", &http::clear_cookie())
        }
        (_, path) if path.starts_with("/api/") && !signed_in => {
            error("401 Unauthorized", "нужен PIN")
        }
        ("GET", "/api/settings") => json("200 OK", &gemini_view(bot)),
        ("POST", "/api/settings") => match serde_json::from_slice::<settings::Change>(body) {
            Ok(change) => match bot.change_gemini_settings(&change).await {
                Ok(()) => json("200 OK", &gemini_view(bot)),
                Err(e) => error("200 OK", &e),
            },
            Err(_) => error("400 Bad Request", "непонятные настройки"),
        },
        ("POST", "/api/voicetest") => match serde_json::from_slice::<VoiceTest>(body) {
            Ok(test) => match bot.voice_test(test.agent).await {
                Ok(()) => json("200 OK", r#"{"ok":"сказано"}"#),
                Err(e) => error("200 OK", &e),
            },
            Err(_) => error("400 Bad Request", "непонятная проверка"),
        },
        ("GET", "/api/zone") => json("200 OK", &zone_view(bot)),
        ("POST", "/api/zone") => match serde_json::from_slice::<ZoneChange>(body) {
            Ok(change) => match bot.set_time_zone(change.zone.as_deref()) {
                Ok(()) => json("200 OK", &zone_view(bot)),
                Err(e) => error("200 OK", &e),
            },
            Err(_) => error("400 Bad Request", "непонятный часовой пояс"),
        },
        ("GET", "/api/youtube") => youtube_state(bot).await,
        ("POST", "/api/youtube") => match serde_json::from_slice::<YouTubeAction>(body) {
            Ok(action) => youtube_action(bot, action).await,
            Err(_) => error("400 Bad Request", "непонятная команда"),
        },
        ("GET", "/api/yandex") => yandex_state(bot).await,
        ("POST", "/api/yandex") => match serde_json::from_slice::<YandexAction>(body) {
            Ok(action) => yandex_action(bot, action).await,
            Err(_) => error("400 Bad Request", "непонятная команда"),
        },
        ("GET", "/api/station") => json("200 OK", &station_view(bot).await.to_string()),
        ("GET", "/api/keys") => json("200 OK", &keys_view(bot).to_string()),
        ("POST", "/api/keys") => match serde_json::from_slice::<KeyAction>(body) {
            Ok(action) => key_action(bot, action).await,
            Err(_) => error("400 Bad Request", "непонятное действие с ключами"),
        },
        ("GET", "/api/chat") => json("200 OK", &chat_view(bot).to_string()),
        ("POST", "/api/chat") => match serde_json::from_slice::<Ask>(body) {
            Ok(ask) => chat_ask(bot, ask).await,
            Err(_) => error("400 Bad Request", "непонятный вопрос"),
        },
        ("GET", "/api/state") => match bot.player().await {
            Ok(state) => json("200 OK", &page_state(&state, liked_now(bot, &state))),
            Err(e) => error("503 Service Unavailable", &e),
        },
        ("POST", "/api/cmd") => match serde_json::from_slice::<Cmd>(body) {
            Ok(cmd) => match command(bot, cmd).await {
                Ok(text) => json("200 OK", &serde_json::json!({ "ok": text }).to_string()),
                Err(e) => error("200 OK", &e),
            },
            Err(_) => error("400 Bad Request", "непонятная команда"),
        },
        ("POST", "/api/stats") => match serde_json::from_slice::<system::Stats>(body) {
            Ok(ask) => system::stats(bot, ask).await,
            Err(_) => error("400 Bad Request", "непонятный период"),
        },
        ("POST", "/api/logs") => match serde_json::from_slice::<system::Logs>(body) {
            Ok(ask) => system::logs(bot, ask),
            Err(_) => error("400 Bad Request", "непонятный запрос лога"),
        },
        ("POST", "/api/report") => match serde_json::from_slice::<system::Report>(body) {
            Ok(ask) => system::report(bot, ask).await,
            Err(_) => error("400 Bad Request", "непонятный отчёт"),
        },
        ("GET", "/api/updates") => system::updates(bot, false).await,
        ("POST", "/api/updates") => match serde_json::from_slice::<system::UpdateAction>(body) {
            Ok(action) => system::update_action(bot, action).await,
            Err(_) => error("400 Bad Request", "непонятное действие"),
        },
        ("POST", "/api/pin") => system::new_pin(bot).await,
        ("POST", "/api/list") => match serde_json::from_slice::<List>(body) {
            Ok(list) => match listing(bot, list).await {
                Ok(text) => json("200 OK", &text),
                Err(e) => error("200 OK", &e),
            },
            Err(_) => error("400 Bad Request", "непонятный список"),
        },
        _ => plain("404 Not Found", ""),
    }
}

#[derive(Deserialize)]
struct Pin {
    pin: String,
}

async fn login(bot: &Bot, body: &[u8], peer: IpAddr) -> Vec<u8> {
    let Ok(Pin { pin }) = serde_json::from_slice::<Pin>(body) else {
        return error("400 Bad Request", "нужен PIN");
    };
    let result = bot
        .panel()
        .auth
        .lock()
        .unwrap()
        .login(&pin, Instant::now().into_std());
    match result {
        Login::Ok(token) => {
            eprintln!("panel: signed in from {peer}");
            http::response(
                "200 OK",
                "application/json",
                b"{}",
                &http::session_cookie(&token),
            )
        }
        Login::Wrong { left } => error(
            "401 Unauthorized",
            &format!("Неверный PIN. Осталось попыток: {left}"),
        ),
        Login::JustLocked => {
            eprintln!(
                "panel: {} wrong PINs in a row, from {peer}; locked",
                auth::MAX_FAILS
            );
            bot.tell_owners(&format!(
                "⚠️ Веб-панель: {} неверных PIN подряд с адреса {peer}. Вход закрыт на {} мин. \
                 Если это не ты — смени PIN в /admin.",
                auth::MAX_FAILS,
                auth::LOCK_FOR.as_secs() / 60
            ))
            .await;
            locked(auth::LOCK_FOR)
        }
        Login::Locked(left) => locked(left),
    }
}

fn locked(left: Duration) -> Vec<u8> {
    error(
        "429 Too Many Requests",
        &format!(
            "Слишком много неверных PIN. Попробуйте через {} мин.",
            left.as_secs().div_ceil(60).max(1)
        ),
    )
}

/// One track as the page gets it: covers and page links only to SoundCloud, YouTube
/// and Yandex Music.
#[derive(Serialize, Deserialize)]
struct Track {
    id: u64,
    artist: String,
    title: String,
    duration: u64,
    #[serde(default)]
    art: String,
    #[serde(default)]
    url: String,
    /// `soundcloud`, `youtube` or `yandex`, by the page link: the player shows where a track is from.
    #[serde(default, skip_deserializing)]
    source: &'static str,
}

fn plain_url(url: &str) -> bool {
    !url.contains(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '\\')
}
fn safe_art(url: &str) -> String {
    let ok = url
        .strip_prefix("https://")
        .and_then(|rest| rest.split('/').next())
        .is_some_and(|host| {
            host.ends_with(".sndcdn.com")
                || matches!(
                    host,
                    "i.ytimg.com" | "avatars.yandex.net" | "avatars.mds.yandex.net"
                )
        })
        && plain_url(url);
    if ok { url.to_owned() } else { String::new() }
}
fn safe_page(url: &str) -> String {
    let ok = (url.starts_with("https://soundcloud.com/")
        || url.starts_with("https://www.youtube.com/watch?v=")
        || url.starts_with("https://music.yandex.ru/"))
        && plain_url(url);
    if ok { url.to_owned() } else { String::new() }
}
fn source(page: &str) -> &'static str {
    if page.starts_with("https://www.youtube.com/") {
        "youtube"
    } else if page.starts_with("https://music.yandex.ru/") {
        "yandex"
    } else {
        "soundcloud"
    }
}

/// Some uploaders' titles arrive HTML-escaped ("Onyx &amp; Dope D.O.D."): shown as typed.
fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#039;", "'")
        .replace("&amp;", "&")
}

impl Track {
    fn cleaned(self) -> Track {
        Track {
            artist: unescape(&self.artist),
            title: unescape(&self.title),
            art: safe_art(&self.art),
            source: source(&self.url),
            url: safe_page(&self.url),
            ..self
        }
    }
    fn from_entry(e: &Entry) -> Track {
        Track {
            id: e.id,
            artist: e.artist.clone(),
            title: e.title.clone(),
            duration: e.duration,
            art: e.art.clone(),
            url: e.url.clone(),
            source: "",
        }
        .cleaned()
    }
}

fn page_state(state: &crate::soundiya::State, liked: Option<bool>) -> String {
    let queue: Vec<Track> = state.queue.iter().map(Track::from_entry).collect();
    let mut artists = state.artists.clone();
    artists.retain(|a| yandex_id(&a.id));
    serde_json::json!({
        "liked": liked,
        "state": state.state,
        "index": state.index,
        "position": state.position,
        "repeat": state.repeat,
        "sleep": state.sleep,
        "volume": state.volume,
        "voice": state.voice,
        "wave": state.wave,
        "artists": artists,
        "signed_in": state.signed_in,
        "queue": queue,
    })
    .to_string()
}

fn gemini_view(bot: &Bot) -> String {
    settings::view(&bot.gemini_settings(), &bot.gemini_keys()).to_string()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VoiceTest {
    agent: bool,
}

/// The tiles' numbers, their small graphs, and soundiya's version.
async fn station_view(bot: &Bot) -> serde_json::Value {
    let panel = bot.panel();
    let stats = panel.station.read().await;
    panel.station.note(&stats);
    let mut view = serde_json::to_value(&stats).unwrap_or_default();
    view["hist"] = serde_json::to_value(panel.station.recent(SPARK_POINTS)).unwrap_or_default();
    let cached = panel
        .soundiya_version
        .lock()
        .unwrap()
        .clone()
        .filter(|(at, _)| at.elapsed() < SOUNDIYA_VERSION_FOR);
    let version = match cached {
        Some((_, version)) => version,
        None => {
            let version = bot.soundiya_version().await;
            *panel.soundiya_version.lock().unwrap() = Some((Instant::now(), version.clone()));
            version
        }
    };
    view["soundiya"] = serde_json::to_value(version).unwrap_or_default();
    view
}

/// What the panel does with the Gemini keys. A key comes only in `add` and goes nowhere
/// but the key file: the panel shows masks.
#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "lowercase", deny_unknown_fields)]
enum KeyAction {
    Add { key: String },
    Remove { n: usize },
    // A struct, not a unit variant: serde lets a unit variant take any other field.
    Check {},
}

/// The keys as the panel shows them: number, mask, and what holds each back.
fn keys_view(bot: &Bot) -> serde_json::Value {
    let (keys, error) = bot.gemini_key_statuses();
    let offset = crate::ask::clock::local_offset();
    let keys: Vec<serde_json::Value> = keys
        .iter()
        .enumerate()
        .map(|(i, key)| {
            let (state, text) = settings::key_state(key, offset);
            serde_json::json!({"n": i + 1, "mask": key.mask, "state": state, "text": text})
        })
        .collect();
    serde_json::json!({"keys": keys, "error": error, "max": crate::ask::keys::MAX_KEYS})
}

async fn key_action(bot: &Bot, action: KeyAction) -> Vec<u8> {
    use crate::ask::keys::Added;
    let mut view = keys_view(bot);
    match action {
        KeyAction::Add { key } => match bot.add_gemini_key(&key, "the panel").await {
            Ok((Added::New(n), verdict)) => {
                view = keys_view(bot);
                view["ok"] = format!("Ключ №{n} сохранён, {verdict}.").into();
            }
            Ok((Added::Already(n), _)) => view["ok"] = format!("Этот ключ уже есть: №{n}.").into(),
            Err(e) => return error("200 OK", &e),
        },
        KeyAction::Remove { n } => match bot.remove_gemini_key(n) {
            Ok(mask) => {
                view = keys_view(bot);
                view["ok"] = format!("Ключ {mask} удалён.").into();
            }
            Err(e) => return error("200 OK", &e),
        },
        KeyAction::Check {} => match bot.check_gemini_keys().await {
            Ok(checks) => {
                view["checks"] = checks
                    .into_iter()
                    .map(|(mask, verdict)| match verdict {
                        Ok(()) => serde_json::json!({"mask": mask, "ok": true, "text": "Google принимает"}),
                        Err(why) => serde_json::json!({"mask": mask, "ok": false, "text": why}),
                    })
                    .collect();
            }
            Err(e) => return error("200 OK", &e),
        },
    }
    json("200 OK", &view.to_string())
}

/// A question typed in the chat; `speak`: the answer is said aloud on the speaker.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    text: String,
    #[serde(default)]
    speak: bool,
}

/// The question as it goes to Gemini: one line, no control characters, at most `CHAT_CHARS`.
fn clean_question(text: &str) -> Option<String> {
    let plain: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let question: String = plain
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(CHAT_CHARS)
        .collect();
    (!question.is_empty()).then_some(question)
}

fn chat_view(bot: &Bot) -> serde_json::Value {
    let panel = bot.panel();
    serde_json::json!({
        "lines": panel.chat.lock().unwrap().iter().collect::<Vec<_>>(),
        "busy": panel.asking.load(Ordering::Acquire),
        "voice": bot.ask_voice_name(),
    })
}

fn chat_push(panel: &Panel, line: ChatLine) {
    let mut chat = panel.chat.lock().unwrap();
    if chat.len() == CHAT_LINES {
        chat.pop_front();
    }
    chat.push_back(line);
}

/// Answers a question from the chat, one at a time.
async fn chat_ask(bot: &Bot, ask: Ask) -> Vec<u8> {
    let Some(question) = clean_question(&ask.text) else {
        return error("200 OK", "пустой вопрос");
    };
    let panel = bot.panel();
    if panel.asking.swap(true, Ordering::AcqRel) {
        return error("200 OK", "ещё отвечаю на прошлый вопрос");
    }
    let now = crate::ask::clock::now;
    chat_push(
        panel,
        ChatLine {
            who: "me",
            text: question.clone(),
            at: now(),
            ms: None,
            voiced: false,
        },
    );
    let started = Instant::now();
    let answer = bot.panel_question(&question, ask.speak).await;
    let ms = Some(started.elapsed().as_millis() as u64);
    let line = match answer {
        Ok(text) => ChatLine {
            who: "ai",
            text,
            at: now(),
            ms,
            voiced: ask.speak,
        },
        Err(why) => ChatLine {
            who: "err",
            text: why,
            at: now(),
            ms,
            voiced: false,
        },
    };
    chat_push(panel, line);
    panel.asking.store(false, Ordering::Release);
    json("200 OK", &chat_view(bot).to_string())
}

/// A time zone from `clock::ZONES`, or `null` for the speaker's own clock.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ZoneChange {
    zone: Option<String>,
}

/// The chosen time zone, the choices with their offsets now, the bot's time and the
/// speaker's own clock's offset.
fn zone_view(bot: &Bot) -> String {
    let now = crate::ask::clock::now();
    zone_json(bot.time_zone().as_deref(), now).to_string()
}

fn zone_json(zone: Option<&str>, now: u64) -> serde_json::Value {
    use crate::ask::clock;
    let zone = zone.and_then(clock::zone);
    let offset = zone.map_or_else(clock::station_offset, |z| z.offset_at(now));
    serde_json::json!({
        "zone": zone.map(|z| z.id),
        "now": clock::spoken_date(now, offset),
        "station": clock::utc_label(clock::station_offset()),
        "zones": clock::ZONES.iter().map(|z| serde_json::json!({
            "id": z.id, "name": z.name, "utc": clock::utc_label(z.offset_at(now)),
        })).collect::<Vec<_>>(),
    })
}

#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "lowercase")]
enum YouTubeAction {
    Login,
    Logout,
    /// Whether what plays goes to the account's watch history.
    History {
        on: bool,
    },
}

/// The sign-in to YouTube (a code to enter at google.com/device) and the sign-out; the liked
/// videos listed before are someone else's after either.
async fn youtube_action(bot: &Bot, action: YouTubeAction) -> Vec<u8> {
    let (command, argument) = match action {
        YouTubeAction::Login => ("YTLOGIN", ""),
        YouTubeAction::Logout => ("YTLOGOUT", ""),
        YouTubeAction::History { on: true } => ("YTWATCH", "on"),
        YouTubeAction::History { on: false } => ("YTWATCH", "off"),
    };
    if command != "YTWATCH" {
        bot.panel()
            .cache
            .lock()
            .unwrap()
            .retain(|key, _| !key.starts_with("YT"));
    }
    if let Err(e) = bot.soundiya(command, argument).await {
        return error("200 OK", &youtube_problem(&e));
    }
    youtube_state(bot).await
}

/// The sign-in as the page gets it; why the last sign-in failed is `problem`, as `error` means
/// that the request itself failed.
async fn youtube_state(bot: &Bot) -> Vec<u8> {
    match bot.youtube_status().await {
        Ok(s) => json(
            "200 OK",
            &serde_json::json!({
                "signed_in": s.signed_in,
                "name": s.name,
                "code": s.code,
                "url": s.url,
                "expires_in": s.expires_in,
                "problem": s.error,
                "history": s.history,
            })
            .to_string(),
        ),
        Err(e) => error("200 OK", &e),
    }
}

fn youtube_problem(error: &str) -> String {
    if error == "unknown command" {
        "эта версия soundiya этого ещё не умеет — обнови её в «Обновлениях»".to_owned()
    } else if error.starts_with("not signed in to YouTube") {
        "нужен вход в YouTube: «Подключения» → YouTube → «Войти»".to_owned()
    } else {
        error.to_owned()
    }
}

#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "lowercase")]
enum YandexAction {
    Login,
    Logout,
    /// The settings of «Моя волна».
    Tune {
        diversity: String,
        mood: String,
        language: String,
    },
}

/// The settings of «Моя волна», in soundiya's words.
#[derive(Serialize, Deserialize)]
struct Wave {
    diversity: String,
    mood: String,
    language: String,
}

/// Asks soundiya for the wave's settings, or gives it new ones (`YMTUNE`).
async fn tune(bot: &Bot, argument: &str) -> Result<Wave, String> {
    let text = bot.soundiya("YMTUNE", argument).await?;
    serde_json::from_str(&text).map_err(|_| "непонятный ответ soundiya".to_owned())
}

/// One word of the wave's settings: `calm`, `not-russian`.
fn setting(word: &str) -> bool {
    (1..=16).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
}

/// The sign-in to Yandex (a code to enter at ya.ru/device) and the sign-out; the likes listed
/// before are someone else's after either.
async fn yandex_action(bot: &Bot, action: YandexAction) -> Vec<u8> {
    let command = match action {
        YandexAction::Login => "YMLOGIN",
        YandexAction::Logout => "YMLOGOUT",
        YandexAction::Tune {
            diversity,
            mood,
            language,
        } => {
            if ![&diversity, &mood, &language]
                .into_iter()
                .all(|w| setting(w))
            {
                return error("200 OK", "нет такой настройки");
            }
            return match tune(bot, &format!("{diversity} {mood} {language}")).await {
                Ok(wave) => json("200 OK", &serde_json::json!({ "wave": wave }).to_string()),
                Err(e) => error("200 OK", &yandex_problem(&e)),
            };
        }
    };
    let panel = bot.panel();
    panel
        .cache
        .lock()
        .unwrap()
        .retain(|key, _| !key.starts_with("YM"));
    panel
        .liked
        .lock()
        .unwrap()
        .retain(|key, _| !key.starts_with("ym:"));
    if let Err(e) = bot.soundiya_slow(command, "", READ_WITHIN).await {
        return error("200 OK", &yandex_problem(&e));
    }
    yandex_state(bot).await
}

/// The sign-in as the page gets it (`problem` as in `youtube_state`), and the wave's settings:
/// none without the sign-in or with a soundiya that has no wave.
async fn yandex_state(bot: &Bot) -> Vec<u8> {
    let status = bot.yandex_status().await;
    let wave = match &status {
        Ok(s) if s.signed_in => tune(bot, "").await.ok(),
        _ => None,
    };
    match status {
        Ok(s) => json(
            "200 OK",
            &serde_json::json!({
                "signed_in": s.signed_in,
                "plus": s.plus,
                "code": s.code,
                "url": s.url,
                "expires_in": s.expires_in,
                "problem": yandex_problem(&s.error),
                "wave": wave,
            })
            .to_string(),
        ),
        Err(e) => error("200 OK", &yandex_problem(&e)),
    }
}

fn yandex_problem(error: &str) -> String {
    if error == "unknown command" {
        "эта версия soundiya этого ещё не умеет — обнови её в «Обновлениях»".to_owned()
    } else if error.starts_with("not signed in to Yandex")
        || error.starts_with("the Yandex sign-in is no longer valid")
    {
        "нужен вход в Яндекс: «Подключения» → Яндекс Музыка → «Войти»".to_owned()
    } else if error.starts_with("Yandex Music gives only a preview") {
        "Яндекс даёт только отрывок: у аккаунта нет подписки Плюс".to_owned()
    } else if error.starts_with("Yandex Music: HTTP 451") {
        "Яндекс Музыка не работает в стране, откуда колонка выходит в сеть".to_owned()
    } else if error == "the code expired" {
        "код больше не действует, запроси новый".to_owned()
    } else {
        error.to_owned()
    }
}

/// An id of Yandex Music (a track, an album, an artist): 1–64 of `[A-Za-z0-9-]`.
fn yandex_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// A playlist of Yandex Music: the owner's number and its own, `77:3`.
fn yandex_playlist(id: &str) -> bool {
    let number = |s: &str| (1..=20).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    id.split_once(':')
        .is_some_and(|(owner, kind)| number(owner) && number(kind))
}

/// An album, an artist or a playlist of Yandex Music.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Shelf {
    Album,
    Artist,
    Playlist,
}

impl Shelf {
    /// What `YMLIST` and `YMOPEN` take.
    fn argument(self, id: &str) -> Result<String, String> {
        let known = match self {
            Shelf::Playlist => yandex_playlist(id),
            _ => yandex_id(id),
        };
        if !known {
            return Err("нет такого списка".into());
        }
        Ok(match self {
            Shelf::Album => format!("album {id}"),
            Shelf::Artist => format!("artist {id}"),
            Shelf::Playlist => format!("playlist {id}"),
        })
    }
}

/// A YouTube playlist id (`PL…`, `LL`, `WL`, …): 2–64 of `[A-Za-z0-9_-]`.
fn playlist_id(id: &str) -> bool {
    (2..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// A YouTube video id: 11 characters of `[A-Za-z0-9_-]`.
fn video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// What the page asks the speaker to do.
#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "lowercase")]
enum Cmd {
    Toggle,
    Next,
    Prev,
    /// To this second of the current track.
    Seek {
        to: u64,
    },
    Volume {
        level: u16,
    },
    Repeat {
        on: bool,
    },
    /// Minutes; 0 turns the timer off.
    Sleep {
        minutes: u32,
    },
    /// A queue entry, from 1.
    Jump {
        n: usize,
    },
    /// The heart: the playing track into the user's likes or out of them.
    Like {
        on: bool,
    },
    Similar,
    Likes,
    Wave,
    Chart {
        trending: bool,
        genre: Option<String>,
    },
    Playlist {
        id: u64,
    },
    /// These tracks, in this order.
    Play {
        ids: Vec<u64>,
    },
    Search {
        q: String,
    },
    /// These YouTube videos, in this order.
    Ytplay {
        videos: Vec<String>,
    },
    /// A YouTube playlist, all of it.
    Ytopenpl {
        id: String,
    },
    /// These tracks of Yandex Music, in this order.
    Ymplay {
        tracks: Vec<String>,
    },
    /// All the likes of Yandex Music.
    Ymlikes,
    /// An album, an artist or a playlist of Yandex Music, all of it.
    Ymopen {
        of: Shelf,
        id: String,
    },
    /// «Моя волна» of Yandex Music.
    Ymwave,
    /// The playing track of Yandex Music: not to be recommended any more, on to the next one.
    Dislike,
}

async fn command(bot: &Bot, cmd: Cmd) -> Result<String, String> {
    let (name, argument) = match cmd {
        Cmd::Like { on } => return like(bot, on).await,
        Cmd::Dislike => return dislike(bot).await,
        Cmd::Toggle => {
            let playing = bot.player().await?.playing();
            (if playing { "PAUSE" } else { "RESUME" }, String::new())
        }
        Cmd::Next => ("NEXT", String::new()),
        Cmd::Prev => ("PREV", String::new()),
        Cmd::Seek { to } => {
            let state = bot.player().await?;
            let duration = state.current().map_or(0, |t| t.duration);
            let to = if duration > 0 {
                to.min(duration.saturating_sub(1))
            } else {
                to
            };
            let step = to as i64 - state.position as i64;
            if step == 0 {
                return Ok("ok".into());
            }
            ("SEEK", step.clamp(-3600, 3600).to_string())
        }
        Cmd::Volume { level } => ("VOLUME", level.min(100).to_string()),
        Cmd::Repeat { on } => ("REPEAT", if on { "on" } else { "off" }.to_owned()),
        Cmd::Sleep { minutes: 0 } => ("SLEEP", "off".to_owned()),
        Cmd::Sleep { minutes } if minutes <= 720 => ("SLEEP", minutes.to_string()),
        Cmd::Sleep { .. } => return Err("таймер — до 12 часов".into()),
        Cmd::Jump { n } if n >= 1 => ("JUMP", n.to_string()),
        Cmd::Jump { .. } => return Err("нет такого трека в очереди".into()),
        Cmd::Similar => ("RELATED", String::new()),
        Cmd::Likes => ("FAV", String::new()),
        Cmd::Wave => ("PLAYIDS", ids_argument(&wave(bot).await?)),
        Cmd::Chart { trending, genre } => (
            if trending { "TRENDING" } else { "TOP" },
            genre.unwrap_or_default(),
        ),
        Cmd::Playlist { id } => ("OPENPL", id.to_string()),
        Cmd::Play { ids } if !ids.is_empty() => ("PLAYIDS", ids_argument(&ids)),
        Cmd::Play { .. } => return Err("нечего включать".into()),
        Cmd::Search { q } if !q.trim().is_empty() => ("PLAY", q),
        Cmd::Search { .. } => return Err("пустой запрос".into()),
        Cmd::Ytplay { videos } if !videos.is_empty() && videos.iter().all(|v| video_id(v)) => {
            // As many as fit the one-line protocol, like `ids_argument`.
            let fit = videos.len().min(QUEUE).min(290 / 12);
            ("YTPLAYIDS", videos[..fit].join(","))
        }
        Cmd::Ytplay { .. } => return Err("нечего включать".into()),
        Cmd::Ytopenpl { id } if playlist_id(&id) => ("YTOPENPL", id),
        Cmd::Ytopenpl { .. } => return Err("нет такого плейлиста".into()),
        Cmd::Ymplay { tracks } if !tracks.is_empty() && tracks.iter().all(|t| yandex_id(t)) => {
            ("YMPLAYIDS", ids_argument(&tracks))
        }
        Cmd::Ymplay { .. } => return Err("нечего включать".into()),
        Cmd::Ymlikes => ("YMLIKES", String::new()),
        Cmd::Ymopen { of, id } => ("YMOPEN", of.argument(&id)?),
        Cmd::Ymwave => ("YMWAVE", String::new()),
    };
    bot.soundiya(name, &argument).await.map_err(|e| {
        if name.starts_with("YM") {
            yandex_problem(&e)
        } else {
            unsupported(&e)
        }
    })
}

/// Ids for `PLAYIDS` and `YMPLAYIDS`, as many as fit the one-line protocol.
fn ids_argument(ids: &[impl std::fmt::Display]) -> String {
    let mut out = String::new();
    for id in ids.iter().take(QUEUE) {
        let next = if out.is_empty() {
            id.to_string()
        } else {
            format!(",{id}")
        };
        if out.len() + next.len() > 290 {
            break;
        }
        out += &next;
    }
    out
}

/// The playing track as a like: SoundCloud's or Yandex Music's track, or YouTube's video.
#[derive(Clone, Debug, PartialEq, Eq)]
enum LikeOf {
    SoundCloud(u64),
    YouTube(String),
    Yandex(String),
}

impl LikeOf {
    fn of(entry: &Entry) -> Option<LikeOf> {
        match source(&entry.url) {
            "youtube" => youtube_video(&entry.url).map(|v| LikeOf::YouTube(v.to_owned())),
            "yandex" => yandex_track(&entry.url).map(|t| LikeOf::Yandex(t.to_owned())),
            _ => (entry.id > 0).then_some(LikeOf::SoundCloud(entry.id)),
        }
    }
    /// What `LIKE` takes.
    fn argument(&self) -> String {
        match self {
            LikeOf::SoundCloud(id) => format!("sc {id}"),
            LikeOf::YouTube(video) => format!("yt {video}"),
            LikeOf::Yandex(track) => format!("ym {track}"),
        }
    }
    fn key(&self) -> String {
        match self {
            LikeOf::SoundCloud(id) => format!("sc:{id}"),
            LikeOf::YouTube(video) => format!("yt:{video}"),
            LikeOf::Yandex(track) => format!("ym:{track}"),
        }
    }
    /// The listing of likes with it, and its key in the panel's cache (as `listing` keeps it).
    fn likes(&self) -> (List, &'static str) {
        match self {
            LikeOf::SoundCloud(_) => (List::Likes, "LIKES "),
            LikeOf::YouTube(_) => (List::Ytliked, "YTLIKED "),
            LikeOf::Yandex(_) => (List::Ymliked, "YMLIKED "),
        }
    }
    /// Whether a listing of likes (the panel's tracks, as JSON) has it.
    fn listed_in(&self, listing: &str) -> bool {
        let tracks: Vec<Track> = serde_json::from_str(listing).unwrap_or_default();
        tracks.iter().any(|t| match self {
            LikeOf::SoundCloud(id) => source(&t.url) == "soundcloud" && t.id == *id,
            LikeOf::YouTube(video) => youtube_video(&t.url) == Some(video.as_str()),
            LikeOf::Yandex(track) => yandex_track(&t.url) == Some(track.as_str()),
        })
    }
}

/// The video id of a YouTube watch address.
fn youtube_video(url: &str) -> Option<&str> {
    url.strip_prefix("https://www.youtube.com/watch?v=")
        .filter(|id| video_id(id))
}

/// The track id of a Yandex Music page: `…/album/1/track/2` or `…/track/2`.
fn yandex_track(url: &str) -> Option<&str> {
    let page = url.strip_prefix("https://music.yandex.ru/")?;
    let (before, id) = page.rsplit_once("track/")?;
    ((before.is_empty() || before.ends_with('/')) && yandex_id(id)).then_some(id)
}

/// Whether the playing track is liked: a heart pressed lately, or the listing of likes the
/// panel keeps. Without that listing, it is asked for in the background (once a minute at
/// most) and the answer is unknown for now. The listings hold the latest likes only
/// (SoundCloud: 100, Yandex Music: 200), so an older like shows as none.
fn liked_now(bot: &Arc<Bot>, state: &crate::soundiya::State) -> Option<bool> {
    let like = LikeOf::of(state.current()?)?;
    let panel = bot.panel();
    if let Some(&(at, on)) = panel.liked.lock().unwrap().get(&like.key())
        && at.elapsed() < CACHE_FOR
    {
        return Some(on);
    }
    let (list, key) = like.likes();
    let likes = panel
        .cache
        .lock()
        .unwrap()
        .get(key)
        .filter(|(at, _)| at.elapsed() < CACHE_FOR)
        .map(|(_, text)| text.clone());
    if let Some(likes) = likes {
        return Some(like.listed_in(&likes));
    }
    let due = {
        let mut asked = panel.likes_asked.lock().unwrap();
        let due = asked
            .get(key)
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(60));
        if due {
            asked.insert(key, Instant::now());
        }
        due
    };
    if due {
        let bot = bot.clone();
        tokio::spawn(async move {
            if let Err(e) = listing(&bot, list).await {
                eprintln!("panel: the likes for the heart: {e}");
            }
        });
    }
    None
}

/// The heart pressed: the playing track liked or unliked; "Мои лайки" are read again next time.
async fn like(bot: &Bot, on: bool) -> Result<String, String> {
    let state = bot.player().await?;
    let like = state
        .current()
        .and_then(LikeOf::of)
        .ok_or_else(|| "ничего не играет".to_owned())?;
    let command = if on { "LIKE" } else { "UNLIKE" };
    bot.soundiya_slow(command, &like.argument(), READ_WITHIN)
        .await
        .map_err(|e| match &like {
            LikeOf::YouTube(_) => youtube_problem(&e),
            LikeOf::Yandex(_) => yandex_problem(&e),
            LikeOf::SoundCloud(_) if e.starts_with("not signed in") => {
                "нужен вход в SoundCloud: soundiya login".to_owned()
            }
            LikeOf::SoundCloud(_) => unsupported(&e),
        })?;
    let panel = bot.panel();
    panel
        .liked
        .lock()
        .unwrap()
        .insert(like.key(), (Instant::now(), on));
    let listed = like.likes().1;
    panel.cache.lock().unwrap().remove(listed);
    panel.likes_asked.lock().unwrap().remove(listed);
    Ok(match (&like, on) {
        (LikeOf::SoundCloud(_), true) => "♥ в лайках SoundCloud",
        (LikeOf::YouTube(_), true) => "♥ в «Понравившихся» YouTube",
        (LikeOf::Yandex(_), true) => "♥ в «Мне нравится» Яндекс Музыки",
        (_, false) => "убрано из лайков",
    }
    .to_owned())
}

/// The crossed heart: Yandex Music stops recommending the playing track and it is skipped.
async fn dislike(bot: &Bot) -> Result<String, String> {
    let state = bot.player().await?;
    let Some(track @ LikeOf::Yandex(_)) = state.current().and_then(LikeOf::of) else {
        return Err("это умеет только Яндекс Музыка".into());
    };
    bot.soundiya_slow("DISLIKE", &track.argument(), READ_WITHIN)
        .await
        .map_err(|e| yandex_problem(&e))?;
    // Whether Yandex took it out of the likes too, its list tells.
    let panel = bot.panel();
    panel.liked.lock().unwrap().remove(&track.key());
    let listed = track.likes().1;
    panel.cache.lock().unwrap().remove(listed);
    panel.likes_asked.lock().unwrap().remove(listed);
    Ok("Яндекс больше не будет это советовать".to_owned())
}

/// An older soundiya without the panel commands says so plainly.
fn unsupported(error: &str) -> String {
    if error == "unknown command" {
        "эта версия soundiya не умеет это — обнови её в /updates".to_owned()
    } else {
        error.to_owned()
    }
}

/// What the page lists.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum List {
    Likes,
    Playlists,
    Chart {
        trending: bool,
        genre: Option<String>,
    },
    Find {
        q: String,
    },
    Similar {
        id: u64,
    },
    Ytfind {
        q: String,
    },
    Ytliked,
    Ytsubs,
    Ytrecs,
    Ythistory,
    Ytmix {
        video: String,
    },
    Ytplaylists,
    Ytplaylist {
        id: String,
    },
    /// The channel a video is from.
    Ytchannel {
        video: String,
    },
    Ymfind {
        q: String,
    },
    Ymliked,
    Ymalbums,
    Ymartists,
    Ymplaylists,
    Ymartist {
        id: String,
    },
}

async fn listing(bot: &Bot, list: List) -> Result<String, String> {
    let (name, argument, cached) = match list {
        List::Likes => ("LIKES", String::new(), true),
        List::Playlists => ("PLAYLISTS", String::new(), true),
        List::Chart { trending, genre } => (
            "CHART",
            format!(
                "{} {}",
                if trending { "trending" } else { "top" },
                genre.unwrap_or_default()
            ),
            true,
        ),
        List::Find { q } if !q.trim().is_empty() => ("FIND", q, false),
        List::Find { .. } => return Err("пустой запрос".into()),
        List::Similar { id } => ("SIMILAR", id.to_string(), true),
        List::Ytfind { q } if !q.trim().is_empty() => ("YTFIND", q, false),
        List::Ytfind { .. } => return Err("пустой запрос".into()),
        List::Ytliked => ("YTLIKED", String::new(), true),
        List::Ytsubs => ("YTSUBS", String::new(), true),
        List::Ytrecs => ("YTRECS", String::new(), true),
        List::Ythistory => ("YTHISTORY", String::new(), false),
        List::Ytmix { video } if video_id(&video) => ("YTMIX", video, true),
        List::Ytplaylists => ("YTPLAYLISTS", String::new(), true),
        List::Ytplaylist { id } if playlist_id(&id) => ("YTPLAYLIST", id, true),
        List::Ymfind { q } if !q.trim().is_empty() => ("YMFIND", q, false),
        List::Ymfind { .. } => return Err("пустой запрос".into()),
        List::Ymliked => ("YMLIKED", String::new(), true),
        List::Ymalbums => ("YMALBUMS", String::new(), true),
        List::Ymartists => ("YMARTISTS", String::new(), true),
        List::Ymplaylists => ("YMPLAYLISTS", String::new(), true),
        List::Ymartist { id } => ("YMLIST", Shelf::Artist.argument(&id)?, true),
        List::Ytchannel { video } if video_id(&video) => ("YTCHANNEL", video, true),
        List::Ytmix { .. } | List::Ytplaylist { .. } | List::Ytchannel { .. } => {
            return Err("нет такого списка".into());
        }
    };
    let key = format!("{name} {argument}");
    if cached
        && let Some((at, text)) = bot.panel().cache.lock().unwrap().get(&key)
        && at.elapsed() < CACHE_FOR
    {
        return Ok(text.clone());
    }
    let text = raw_listing(bot, name, &argument).await?;
    let clean = match name {
        "PLAYLISTS" => clean_playlists(&text)?,
        "YTPLAYLISTS" => clean_youtube_playlists(&text)?,
        "YMALBUMS" | "YMARTISTS" | "YMPLAYLISTS" => clean_yandex_shelf(&text)?,
        _ => clean_tracks(&text)?,
    };
    if cached {
        let mut cache = bot.panel().cache.lock().unwrap();
        cache.retain(|_, (at, _)| at.elapsed() < CACHE_FOR);
        cache.insert(key, (Instant::now(), clean.clone()));
    }
    Ok(clean)
}

async fn raw_listing(bot: &Bot, name: &str, argument: &str) -> Result<String, String> {
    let _slot = bot
        .panel()
        .listings
        .acquire()
        .await
        .map_err(|e| e.to_string())?;
    bot.soundiya_slow(name, argument, LISTING_WITHIN)
        .await
        .map_err(|e| match e.as_str() {
            e if name.starts_with("YT") => youtube_problem(e),
            e if name.starts_with("YM") => yandex_problem(e),
            e if e.starts_with("not signed in") => {
                "нужен вход в SoundCloud: soundiya login".to_owned()
            }
            e => unsupported(e),
        })
}

fn clean_tracks(text: &str) -> Result<String, String> {
    let tracks: Vec<Track> =
        serde_json::from_str(text).map_err(|_| "непонятный ответ soundiya".to_owned())?;
    let tracks: Vec<Track> = tracks.into_iter().map(Track::cleaned).collect();
    serde_json::to_string(&tracks).map_err(|e| e.to_string())
}

#[derive(Serialize, Deserialize)]
struct Playlist {
    id: u64,
    title: String,
    count: u64,
    #[serde(default)]
    art: String,
    #[serde(default)]
    user: String,
}

/// A playlist of the YouTube account, as the page gets it.
#[derive(Serialize, Deserialize)]
struct YouTubePlaylist {
    id: String,
    title: String,
    #[serde(default)]
    count: String,
    #[serde(default)]
    art: String,
}

fn clean_youtube_playlists(text: &str) -> Result<String, String> {
    let lists: Vec<YouTubePlaylist> =
        serde_json::from_str(text).map_err(|_| "непонятный ответ soundiya".to_owned())?;
    let lists: Vec<YouTubePlaylist> = lists
        .into_iter()
        .filter(|p| playlist_id(&p.id))
        .map(|p| YouTubePlaylist {
            title: unescape(&p.title),
            count: unescape(&p.count),
            art: safe_art(&p.art),
            ..p
        })
        .collect();
    serde_json::to_string(&lists).map_err(|e| e.to_string())
}

/// A liked album or artist of Yandex Music, or a playlist, as the page gets it.
#[derive(Serialize, Deserialize)]
struct Shelved {
    id: String,
    title: String,
    #[serde(default)]
    artist: String,
    /// Tracks in it; 0: not known.
    #[serde(default)]
    count: u64,
    #[serde(default)]
    art: String,
}

fn clean_yandex_shelf(text: &str) -> Result<String, String> {
    let shelf: Vec<Shelved> =
        serde_json::from_str(text).map_err(|_| "непонятный ответ soundiya".to_owned())?;
    let shelf: Vec<Shelved> = shelf
        .into_iter()
        .filter(|s| yandex_id(&s.id) || yandex_playlist(&s.id))
        .map(|s| Shelved {
            title: unescape(&s.title),
            artist: unescape(&s.artist),
            art: safe_art(&s.art),
            ..s
        })
        .collect();
    serde_json::to_string(&shelf).map_err(|e| e.to_string())
}

fn clean_playlists(text: &str) -> Result<String, String> {
    let lists: Vec<Playlist> =
        serde_json::from_str(text).map_err(|_| "непонятный ответ soundiya".to_owned())?;
    let lists: Vec<Playlist> = lists
        .into_iter()
        .map(|p| Playlist {
            title: unescape(&p.title),
            user: unescape(&p.user),
            art: safe_art(&p.art),
            ..p
        })
        .collect();
    serde_json::to_string(&lists).map_err(|e| e.to_string())
}

/// The wave: tracks like a few of the likes (or like the current track), new to the
/// listener, mixed so that no one source comes in a row.
async fn wave(bot: &Bot) -> Result<Vec<u64>, String> {
    let likes: Vec<Track> = match listing(bot, List::Likes).await {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    let mut seeds: Vec<u64> = likes.iter().take(60).map(|t| t.id).collect();
    shuffle(&mut seeds);
    seeds.truncate(5);
    if seeds.is_empty() {
        let state = bot.player().await?;
        seeds.extend(state.current().map(|t| t.id));
    }
    if seeds.is_empty() {
        return Err("для волны нужен вход в SoundCloud с лайками или играющий трек".into());
    }
    let mut lists: Vec<Vec<u64>> = Vec::new();
    for seed in &seeds {
        if let Ok(text) = listing(bot, List::Similar { id: *seed }).await {
            let similar: Vec<Track> = serde_json::from_str(&text).unwrap_or_default();
            lists.push(similar.into_iter().map(|t| t.id).collect());
        }
    }
    let known: std::collections::HashSet<u64> = likes
        .iter()
        .map(|t| t.id)
        .chain(seeds.iter().copied())
        .collect();
    let mixed = interleave(&lists, &known, QUEUE);
    if mixed.is_empty() {
        return Err("SoundCloud не подобрал похожих треков, попробуйте ещё раз".into());
    }
    Ok(mixed)
}

/// Takes from each list in turn, skipping known and repeated tracks.
fn interleave(
    lists: &[Vec<u64>],
    known: &std::collections::HashSet<u64>,
    limit: usize,
) -> Vec<u64> {
    let mut out: Vec<u64> = Vec::new();
    let longest = lists.iter().map(Vec::len).max().unwrap_or(0);
    for i in 0..longest {
        for list in lists {
            if let Some(&id) = list.get(i)
                && !known.contains(&id)
                && !out.contains(&id)
            {
                out.push(id);
                if out.len() == limit {
                    return out;
                }
            }
        }
    }
    out
}

fn shuffle<T>(items: &mut [T]) {
    for i in (1..items.len()).rev() {
        let Ok(j) = auth::random_below(i as u32 + 1) else {
            return;
        };
        items.swap(i, j as usize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name the script asks for and the page lacks stops the whole panel in the browser.
    #[test]
    fn what_the_script_asks_for_is_on_the_page() {
        let mut ids = 0;
        for call in ["$('", "ring('"] {
            for part in SCRIPT.split(call).skip(1) {
                let id = part.split('\'').next().unwrap();
                if id.ends_with('-') {
                    continue; // "page-" and the view's name
                }
                assert!(PAGE.contains(&format!("id=\"{id}\"")), "no #{id}");
                ids += 1;
            }
        }
        assert!(ids > 100, "{ids}");
        for file in ["/inter-cyrillic.woff2", "/inter-latin.woff2"] {
            assert!(STYLE.contains(file), "{file}");
        }
    }

    #[test]
    fn key_actions_are_only_the_three() {
        let parse = |text: &str| serde_json::from_str::<KeyAction>(text).is_ok();
        assert!(parse(r#"{"do":"add","key":"x"}"#) && parse(r#"{"do":"remove","n":1}"#));
        assert!(parse(r#"{"do":"check"}"#));
        for bad in [
            r#"{"do":"show"}"#,
            r#"{"do":"check","all":1}"#,
            r#"{"do":"add","key":"x","to":"y"}"#,
            r#"{"do":"remove","n":-1}"#,
            r#"{"do":"add"}"#,
        ] {
            assert!(!parse(bad), "{bad}");
        }
    }

    #[test]
    fn chat_questions_are_one_clean_line() {
        assert_eq!(
            clean_question("  сколько\u{7} лететь\n\nдо   Луны?  ").as_deref(),
            Some("сколько лететь до Луны?")
        );
        assert_eq!(clean_question(" \t\n"), None);
        assert_eq!(
            clean_question(&"я".repeat(500)).unwrap().chars().count(),
            CHAT_CHARS
        );
    }

    #[test]
    fn covers_and_pages_only_from_the_three_sources() {
        assert_eq!(
            safe_art("https://i1.sndcdn.com/artworks-1-large.jpg"),
            "https://i1.sndcdn.com/artworks-1-large.jpg"
        );
        let thumbnail = "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg";
        assert_eq!(safe_art(thumbnail), thumbnail);
        let video = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
        assert_eq!(safe_page(video), video);
        assert_eq!(source(video), "youtube");
        assert_eq!(source("https://soundcloud.com/a/b"), "soundcloud");
        for cover in [
            "https://avatars.yandex.net/get-music-content/1/a/400x400",
            "https://avatars.mds.yandex.net/get-music-content/1/a/400x400",
        ] {
            assert_eq!(safe_art(cover), cover);
        }
        let track = "https://music.yandex.ru/album/9/track/101";
        assert_eq!(safe_page(track), track);
        assert_eq!(source(track), "yandex");
        for bad in [
            "https://avatars.yandex.net.evil.com/a",
            "https://x.avatars.yandex.net/a",
            "https://yandex.net/a",
            "http://i1.sndcdn.com/a.jpg",
            "https://evil.com/a.jpg",
            "https://sndcdn.com.evil.com/a",
            "https://i.ytimg.com.evil.com/a.jpg",
            "https://x.i.ytimg.com/a.jpg",
            "http://i.ytimg.com/a.jpg",
            "javascript:alert(1)",
            "https://i1.sndcdn.com/a\".jpg",
            "",
        ] {
            assert_eq!(safe_art(bad), "", "{bad}");
        }
        assert_eq!(
            safe_page("https://soundcloud.com/a/b"),
            "https://soundcloud.com/a/b"
        );
        for bad in [
            "https://soundcloud.com.evil/a",
            "http://soundcloud.com/a",
            "javascript:x",
            "https://soundcloud.com/a b",
            "https://www.youtube.com/channel/x",
            "https://www.youtube.com.evil/watch?v=x",
            "https://www.youtube.com/watch?v=x\"y",
            "https://music.yandex.ru.evil/track/1",
            "http://music.yandex.ru/track/1",
            "https://music.yandex.ru/track/1\"",
        ] {
            assert_eq!(safe_page(bad), "", "{bad}");
        }
    }

    #[test]
    fn escaped_titles_are_shown_as_typed() {
        assert_eq!(unescape("Onyx &amp; Dope D.O.D."), "Onyx & Dope D.O.D.");
        assert_eq!(
            unescape("a &lt;b&gt; &quot;c&quot; d&#39;s"),
            "a <b> \"c\" d's"
        );
        // Decoded once: "&amp;lt;" was "&lt;" as typed.
        assert_eq!(unescape("&amp;lt;"), "&lt;");
    }

    #[test]
    fn listings_are_rebuilt_not_passed_through() {
        let text = r#"[{"id":1,"artist":"A","title":"<b>T</b>","duration":10,"art":"https://evil.com/x.jpg","url":"https://soundcloud.com/a/t","extra":"x"}]"#;
        let out = clean_tracks(text).unwrap();
        assert_eq!(
            out,
            r#"[{"id":1,"artist":"A","title":"<b>T</b>","duration":10,"art":"","url":"https://soundcloud.com/a/t","source":"soundcloud"}]"#
        );
        // A source sent along is not taken: it comes from the page link.
        let video = r#"[{"id":2,"artist":"K","title":"V","duration":5,"art":"https://i.ytimg.com/vi/x/hq.jpg","url":"https://www.youtube.com/watch?v=x","source":"<script>"}]"#;
        assert!(clean_tracks(video).unwrap().ends_with(r#""source":"youtube"}]"#));
        assert!(clean_tracks("not json").is_err());
        let lists = clean_playlists(
            r#"[{"id":5,"title":"P","count":3,"art":"https://i1.sndcdn.com/p.jpg","user":"U"}]"#,
        )
        .unwrap();
        assert!(lists.contains("https://i1.sndcdn.com/p.jpg"));
    }

    #[test]
    fn youtube_videos_are_checked_and_fit_one_line() {
        assert!(video_id("dQw4w9WgXcQ") && video_id("a_b-c123456"));
        for bad in ["", "dQw4w9WgXc", "dQw4w9WgXcQQ", "dQw4w9WgX Q", "dQw4w9WgX,Q", "../../etc/x"] {
            assert!(!video_id(bad), "{bad}");
        }
        let ok: Cmd = serde_json::from_str(r#"{"do":"ytplay","videos":["dQw4w9WgXcQ"]}"#).unwrap();
        assert!(matches!(ok, Cmd::Ytplay { .. }));
        assert!(serde_json::from_str::<List>(r#"{"kind":"ytfind","q":"кино"}"#).is_ok());
        assert!(serde_json::from_str::<List>(r#"{"kind":"ytliked"}"#).is_ok());
        for kind in ["ytsubs", "ytrecs", "ythistory", "ytplaylists"] {
            assert!(serde_json::from_str::<List>(&format!(r#"{{"kind":"{kind}"}}"#)).is_ok(), "{kind}");
        }
        assert!(playlist_id("PLabc_DEF-123") && playlist_id("WL"));
        assert!(!playlist_id("PL x") && !playlist_id("P") && !playlist_id("PL\nNEXT"));
        let lists = clean_youtube_playlists(
            r#"[{"id":"PLok","title":"A &amp; B","count":"3 видео","art":"https://evil.com/x.jpg"},{"id":"bad id","title":"x"}]"#,
        )
        .unwrap();
        assert_eq!(lists, r#"[{"id":"PLok","title":"A & B","count":"3 видео","art":""}]"#);
        assert_eq!(290 / 12 * 12 - 1, 287);
        assert_eq!(
            youtube_problem("not signed in to YouTube (the bot's /admin -> YouTube)"),
            "нужен вход в YouTube: «Подключения» → YouTube → «Войти»"
        );
    }

    #[test]
    fn yandex_music_is_checked_and_fits_one_line() {
        assert!(yandex_id("101") && yandex_id("0f3a-b2"));
        for bad in ["", "1/2", "1,2", "1 2", "1\nNEXT", "../1", &"1".repeat(65)] {
            assert!(!yandex_id(bad), "{bad}");
        }
        for ok in [
            r#"{"do":"ymplay","tracks":["101","102"]}"#,
            r#"{"do":"ymlikes"}"#,
            r#"{"do":"ymopen","of":"album","id":"9"}"#,
            r#"{"do":"ymopen","of":"artist","id":"7"}"#,
            r#"{"do":"ymopen","of":"playlist","id":"77:3"}"#,
            r#"{"do":"ymwave"}"#,
            r#"{"do":"dislike"}"#,
        ] {
            assert!(serde_json::from_str::<Cmd>(ok).is_ok(), "{ok}");
        }
        assert!(serde_json::from_str::<Cmd>(r#"{"do":"ymopen","of":"station","id":"9"}"#).is_err());
        // An artist's songs: by the id of Yandex Music, or by a video of the channel.
        for list in [
            r#"{"kind":"ymartist","id":"7"}"#,
            r#"{"kind":"ytchannel","video":"dQw4w9WgXcQ"}"#,
        ] {
            assert!(serde_json::from_str::<List>(list).is_ok(), "{list}");
        }
        for kind in ["ymliked", "ymalbums", "ymartists", "ymplaylists"] {
            assert!(
                serde_json::from_str::<List>(&format!(r#"{{"kind":"{kind}"}}"#)).is_ok(),
                "{kind}"
            );
        }
        assert_eq!(Shelf::Album.argument("9"), Ok("album 9".into()));
        assert_eq!(Shelf::Artist.argument("7"), Ok("artist 7".into()));
        assert!(Shelf::Album.argument("9 8").is_err());
        assert_eq!(Shelf::Playlist.argument("77:3"), Ok("playlist 77:3".into()));
        for bad in ["77", "77:", ":3", "7:3:1", "7:3\nNEXT", "a:3"] {
            assert!(Shelf::Playlist.argument(bad).is_err(), "{bad}");
        }
        assert!(Shelf::Album.argument("77:3").is_err());
        assert!(setting("calm") && setting("not-russian"));
        for bad in ["", "Calm", "calm any", "calm\nNEXT", "aaaaaaaaaaaaaaaaa"] {
            assert!(!setting(bad), "{bad}");
        }
        // As many ids as fit, however long they are.
        let long: Vec<String> = (0..9).map(|i| format!("{i}{}", "a".repeat(63))).collect();
        assert_eq!(ids_argument(&long), long[..4].join(","));
        let shelf = clean_yandex_shelf(
            r#"[{"id":"9","title":"A &amp; B","artist":"C","count":3,"art":"https://evil.com/x.jpg","x":1},{"id":"b d","title":"x"},{"id":"7","title":"D"}]"#,
        )
        .unwrap();
        assert_eq!(
            shelf,
            r#"[{"id":"9","title":"A & B","artist":"C","count":3,"art":""},{"id":"7","title":"D","artist":"","count":0,"art":""}]"#
        );
        for (said, told) in [
            (
                "not signed in to Yandex Music (the panel: Подключения)",
                "нужен вход",
            ),
            (
                "the Yandex sign-in is no longer valid; sign in again",
                "нужен вход",
            ),
            (
                "Yandex Music gives only a preview: the account needs Plus",
                "нет подписки Плюс",
            ),
            ("unknown command", "обнови её"),
            (
                "Yandex Music: HTTP 451 Unavailable For Legal Reasons",
                "не работает в стране",
            ),
            ("Yandex Music: HTTP 500 x", "Yandex Music: HTTP 500 x"),
            ("", ""),
        ] {
            assert!(yandex_problem(said).contains(told), "{said}");
        }
    }

    #[test]
    fn the_heart_knows_whose_like_the_track_is() {
        let entry = |id: u64, url: &str| Entry {
            id,
            artist: "A".into(),
            title: "T".into(),
            duration: 1,
            art: String::new(),
            url: url.into(),
        };
        let sc = LikeOf::of(&entry(42, "https://soundcloud.com/a/t")).unwrap();
        assert_eq!((sc.argument(), sc.key()), ("sc 42".into(), "sc:42".into()));
        let yt = LikeOf::of(&entry(
            4503599627370500,
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
        ))
        .unwrap();
        assert_eq!(yt.argument(), "yt dQw4w9WgXcQ");
        assert_eq!(
            LikeOf::of(&entry(7, "https://www.youtube.com/watch?v=bad")),
            None
        );
        assert_eq!(LikeOf::of(&entry(0, "")), None);
        for page in [
            "https://music.yandex.ru/album/9/track/101",
            "https://music.yandex.ru/track/101",
        ] {
            let ym = LikeOf::of(&entry(2251799813685300, page)).unwrap();
            assert_eq!(
                (ym.argument(), ym.key()),
                ("ym 101".into(), "ym:101".into())
            );
            let listed = r#"[{"id":5,"artist":"A","title":"T","duration":1,"url":"https://music.yandex.ru/album/8/track/101"}]"#;
            assert!(ym.listed_in(&clean_tracks(listed).unwrap()));
        }
        for page in [
            "https://music.yandex.ru/album/9",
            "https://music.yandex.ru/track/",
            "https://music.yandex.ru/xtrack/1",
        ] {
            assert_eq!(LikeOf::of(&entry(5, page)), None, "{page}");
        }
        let likes = r#"[{"id":42,"artist":"A","title":"T","duration":1,"art":"","url":"https://soundcloud.com/a/t","source":""},
            {"id":9,"artist":"B","title":"V","duration":1,"art":"","url":"https://www.youtube.com/watch?v=dQw4w9WgXcQ","source":""}]"#;
        let cleaned = clean_tracks(likes).unwrap();
        assert!(sc.listed_in(&cleaned) && yt.listed_in(&cleaned));
        assert!(!LikeOf::SoundCloud(43).listed_in(&cleaned));
        assert!(!sc.listed_in("not json"));
    }

    #[test]
    fn commands_are_typed() {
        for ok in [
            r#"{"do":"toggle"}"#,
            r#"{"do":"seek","to":30}"#,
            r#"{"do":"volume","level":40}"#,
            r#"{"do":"play","ids":[1,2]}"#,
            r#"{"do":"chart","trending":true,"genre":"рок"}"#,
            r#"{"do":"search","q":"bonobo"}"#,
            r#"{"do":"like","on":true}"#,
        ] {
            assert!(serde_json::from_str::<Cmd>(ok).is_ok(), "{ok}");
        }
        for bad in [
            r#"{"do":"rm"}"#,
            r#"{"do":"volume","level":-1}"#,
            r#"{"do":"seek","to":"x"}"#,
            r#"{"do":"like"}"#,
            r#"{}"#,
            "[]",
        ] {
            assert!(serde_json::from_str::<Cmd>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn playids_fit_the_protocol() {
        let ids: Vec<u64> = (0..40).map(|i| 9_000_000_000 + i).collect();
        let arg = ids_argument(&ids);
        assert!(arg.len() <= 290);
        assert_eq!(arg.split(',').count(), 26.min(QUEUE).min(290 / 11));
        assert_eq!(ids_argument(&[1, 2, 3]), "1,2,3");
    }

    #[test]
    fn the_wave_mixes_sources_and_skips_known_tracks() {
        let known: std::collections::HashSet<u64> = [1, 2].into_iter().collect();
        let lists = vec![vec![1, 10, 11, 12], vec![20, 10, 21], vec![30]];
        assert_eq!(interleave(&lists, &known, 25), [20, 30, 10, 11, 21, 12]);
        assert_eq!(interleave(&lists, &known, 2), [20, 30]);
        let mut v: Vec<u32> = (0..50).collect();
        shuffle(&mut v);
        let mut sorted = v.clone();
        sorted.sort();
        assert_eq!(sorted, (0..50).collect::<Vec<_>>());
    }
}
