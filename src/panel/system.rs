//! The panel's «Система»: the graphs over a period, the logs (masked, `logs`), a report made of
//! them, the releases of the bot and soundiya with their updates, and a new PIN.
use super::{Panel, error, json, logs, station};
use crate::{
    VERSION,
    ask::clock,
    bot::Bot,
    selfupdate,
    updates::{BotRelease, Installed, Release},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;

/// The periods the graphs show, seconds.
const RANGES: [u64; 4] = [900, 3600, 6 * 3600, 24 * 3600];
/// Points a graph gets at most.
const GRAPH_POINTS: usize = 360;
/// Lines of each log in a report.
const REPORT_LINES: usize = 200;
/// A report goes to Telegram at most this often.
const REPORT_EVERY: Duration = Duration::from_secs(30);
/// What GitHub said is kept this long; «Проверить» asks again, but not more often than
/// `CHECK_AGAIN`.
const RELEASES_FOR: Duration = Duration::from_secs(10 * 60);
const CHECK_AGAIN: Duration = Duration::from_secs(15);
/// Lines of a release's notes shown.
const NOTE_LINES: usize = 12;

/// The install of soundiya the panel started: under way, or how it went.
#[derive(Serialize, Clone, Debug, Default)]
pub struct Job {
    pub busy: bool,
    /// The release being, or last, installed.
    pub tag: String,
    /// Done: whether it worked, and what the autoupdater said (masked).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
}

// ---- graphs ----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stats {
    range: u64,
}

pub async fn stats(bot: &Bot, ask: Stats) -> Vec<u8> {
    if !RANGES.contains(&ask.range) {
        return error("400 Bad Request", "непонятный период");
    }
    let panel = bot.panel();
    let now = panel.station.read().await;
    panel.station.note(&now);
    let view = json!({
        "points": panel.station.range(ask.range, GRAPH_POINTS),
        "mem_total": now.mem_total,
        "range": ask.range,
    });
    json("200 OK", &view.to_string())
}

// ---- logs ----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Logs {
    src: Source,
    #[serde(default)]
    q: String,
    #[serde(default)]
    problems: bool,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
enum Source {
    Bot,
    Soundiya,
}

fn masks(bot: &Bot) -> logs::Masks {
    logs::Masks {
        names: bot.known_names(),
    }
}

fn today() -> String {
    clock::stamp(clock::now(), clock::local_offset())[..10].to_owned()
}

fn path(bot: &Bot, src: Source) -> &str {
    let (bot_log, soundiya_log) = bot.log_paths();
    match src {
        Source::Bot => bot_log,
        Source::Soundiya => soundiya_log,
    }
}

pub fn logs(bot: &Bot, ask: Logs) -> Vec<u8> {
    if ask.q.chars().count() > 100 {
        return error("400 Bad Request", "слишком длинный поиск");
    }
    let file = path(bot, ask.src);
    let view = match logs::tail(file) {
        Ok(raw) => {
            let lines = logs::view(
                &raw,
                &masks(bot),
                &today(),
                &ask.q,
                ask.problems,
                logs::LINES,
            );
            json!({ "lines": lines, "total": raw.len(), "file": file })
        }
        Err(e) => json!({ "lines": [], "total": 0, "file": file, "empty": e }),
    };
    json("200 OK", &view.to_string())
}

// ---- the report ----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    to: ReportTo,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum ReportTo {
    File,
    Telegram,
}

pub async fn report(bot: &Bot, ask: Report) -> Vec<u8> {
    let now = clock::now();
    let offset = clock::local_offset();
    let at = clock::stamp(now, offset);
    let name = format!(
        "soundiya-tg-report-{}-{}.txt",
        &at[..10],
        at[11..16].replace(':', "")
    );
    match ask.to {
        ReportTo::File => {
            let text = report_text(bot, &at, offset).await;
            let disposition = format!("Content-Disposition: attachment; filename=\"{name}\"\r\n");
            super::http::response(
                "200 OK",
                "text/plain; charset=utf-8",
                text.as_bytes(),
                &disposition,
            )
        }
        ReportTo::Telegram => {
            let panel = bot.panel();
            {
                let mut sent = panel.report_sent.lock().unwrap();
                if sent.is_some_and(|at| at.elapsed() < REPORT_EVERY) {
                    return error("200 OK", "отчёт только что ушёл: подожди полминуты");
                }
                *sent = Some(Instant::now());
            }
            let text = report_text(bot, &at, offset).await;
            let caption = "📋 Отчёт из веб-панели: версии, состояние и последние строки логов (личное закрыто масками)";
            match bot.send_owners_file(&name, text.as_bytes(), caption).await {
                Ok(()) => json("200 OK", r#"{"ok":"Отчёт отправлен тебе в Telegram"}"#),
                Err(e) => {
                    *panel.report_sent.lock().unwrap() = None;
                    error("200 OK", &format!("не отправился: {e}"))
                }
            }
        }
    }
}

/// The report: versions, the speaker's numbers, the last hour's graphs, the end of both logs.
/// Everything in it is masked as the panel's «Логи» are.
async fn report_text(bot: &Bot, at: &str, offset: i64) -> String {
    let panel = bot.panel();
    let stats = panel.station.read().await;
    panel.station.note(&stats);
    let soundiya = bot.soundiya_version().await;
    let settings = bot.gemini_settings();
    let keys = bot.gemini_keys();
    let player = match bot.player().await {
        Ok(state) => format!(
            "{}, громкость {}, в очереди {}",
            state.state,
            state.volume.map_or("?".into(), |v| format!("{v} %")),
            state.queue.len()
        ),
        Err(e) => format!("не отвечает ({e})"),
    };
    let masks = masks(bot);
    let opt = |v: Option<String>| v.unwrap_or_else(|| "нет данных".into());
    let mut text = format!(
        "Отчёт soundiya-tg — {at} ({})\n\
         Личное закрыто масками: id и имена, адреса, @бот, фразы и вопросы, ключи, параметры ссылок.\n\n\
         == Версии\n\
         бот: {VERSION}\n\
         soundiya: {}\n\
         колонка работает: {}\n\n\
         == Состояние\n\
         плеер: {player}\n\
         память: {}\n\
         процессор: {}\n\
         температура: {}\n\
         Wi-Fi: {}\n\
         свободно на /data: {}\n\
         «Алиса, узнай»: {}; разговор: {}; ключей Gemini: {} (на паузе {})\n",
        clock::utc_label(offset),
        opt(soundiya),
        opt(stats.uptime.map(spoken_uptime)),
        opt(stats
            .mem_used
            .zip(stats.mem_total)
            .map(|(u, t)| format!("{u} из {t} МБ"))),
        opt(stats.cpu.map(|c| match stats.own {
            Some(own) => format!("{c} % (soundiya и бот — {own} %)"),
            None => format!("{c} %"),
        })),
        opt(stats.temp.map(|t| format!("{t:.1} °C"))),
        opt(stats.wifi.map(|w| format!("{w} дБм"))),
        opt(stats
            .data_free
            .zip(stats.data_total)
            .map(|(f, t)| format!("{f} из {t} МБ"))),
        if settings.on { "вкл" } else { "выкл" },
        if settings.talk { "вкл" } else { "выкл" },
        keys.count,
        keys.paused,
    );
    text = logs::mask(&text, &masks);
    text += "\n== Графики за час (мин / сред / макс)\n";
    text += &hour_summary(&panel.station.range(3600, usize::MAX));
    let today = &at[..10];
    for (title, src) in [("бота", Source::Bot), ("soundiya", Source::Soundiya)] {
        let file = path(bot, src);
        text += &format!("\n== Лог {title} ({file}), последние {REPORT_LINES} строк\n");
        match logs::tail(file) {
            Ok(raw) => {
                for line in logs::view(&raw, &masks, today, "", false, REPORT_LINES) {
                    let mark = match line.l {
                        "e" => "! ",
                        "w" => "~ ",
                        _ => "  ",
                    };
                    match &line.t {
                        Some(t) => text += &format!("{mark}{t} {}\n", line.x),
                        None => text += &format!("{mark}{}\n", line.x),
                    }
                }
            }
            Err(e) => text += &format!("{e}\n"),
        }
    }
    text
}

fn spoken_uptime(seconds: u64) -> String {
    let (d, h, m) = (seconds / 86400, seconds % 86400 / 3600, seconds % 3600 / 60);
    if d > 0 {
        format!("{d} д {h} ч")
    } else if h > 0 {
        format!("{h} ч {m} мин")
    } else {
        format!("{m} мин")
    }
}

/// "процессор: 4 / 21 / 59 %" and the like, for the numbers the points have.
fn hour_summary(points: &[station::Point]) -> String {
    if points.is_empty() {
        return "точек пока нет\n".into();
    }
    let line = |name: &str, unit: &str, values: Vec<f32>, digits: usize| {
        if values.is_empty() {
            return format!("{name}: нет данных\n");
        }
        let min = values.iter().copied().fold(f32::INFINITY, f32::min);
        let max = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let avg = values.iter().sum::<f32>() / values.len() as f32;
        format!("{name}: {min:.digits$} / {avg:.digits$} / {max:.digits$} {unit}\n")
    };
    let pick = |f: fn(&station::Point) -> Option<f32>| points.iter().filter_map(f).collect();
    [
        line("процессор", "%", pick(|p| p.cpu.map(f32::from)), 0),
        line("soundiya и бот", "%", pick(|p| p.own.map(f32::from)), 0),
        line("температура", "°C", pick(|p| p.temp), 1),
        line("память", "%", pick(|p| p.mem.map(f32::from)), 0),
        line("Wi-Fi", "дБм", pick(|p| p.wifi.map(|w| w as f32)), 0),
    ]
    .concat()
        + &format!("точек: {}, раз в 30 с\n", points.len())
}

// ---- updates ----

#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "lowercase", deny_unknown_fields)]
pub enum UpdateAction {
    Check {},
    Bot {},
    Soundiya {},
}

pub async fn updates(bot: &Arc<Bot>, force: bool) -> Vec<u8> {
    match releases_view(bot, force).await {
        Ok(view) => json("200 OK", &with_job(bot, view).to_string()),
        Err(e) => error("200 OK", &e),
    }
}

pub async fn update_action(bot: &Arc<Bot>, action: UpdateAction) -> Vec<u8> {
    match action {
        UpdateAction::Check {} => updates(bot, true).await,
        UpdateAction::Bot {} => {
            let view = match releases_view(bot, false).await {
                Ok(view) => view,
                Err(e) => return error("200 OK", &e),
            };
            let Some(tag) = view["bot"]["tag"]
                .as_str()
                .filter(|_| view["bot"]["newer"] == true)
            else {
                return error("200 OK", "новой версии бота нет");
            };
            if view["bot"]["can"] != true {
                return error(
                    "200 OK",
                    "этот бот запущен не из папки установки: обнови его через install.sh",
                );
            }
            match bot.update_bot_from_panel(tag).await {
                Ok(to) => json(
                    "200 OK",
                    &json!({ "ok": format!("Ставлю {to}: бот перезапускается, панель переподключится сама"), "restart": to })
                        .to_string(),
                ),
                Err(e) => error("200 OK", &format!("не обновлён: {e}")),
            }
        }
        UpdateAction::Soundiya {} => {
            let view = match releases_view(bot, false).await {
                Ok(view) => view,
                Err(e) => return error("200 OK", &e),
            };
            let Some(tag) = view["soundiya"]["tag"]
                .as_str()
                .filter(|_| view["soundiya"]["newer"] == true)
            else {
                return error("200 OK", "новой версии soundiya нет");
            };
            let tag = tag.to_owned();
            {
                let mut job = bot.panel().job.lock().unwrap();
                if job.busy {
                    return error("200 OK", "установка уже идёт");
                }
                *job = Job {
                    busy: true,
                    tag: tag.clone(),
                    ..Job::default()
                };
            }
            let worker = bot.clone();
            tokio::spawn(async move {
                let result = worker.install_soundiya(&tag).await;
                let masks = masks(&worker);
                let (ok, text) = match result {
                    Ok(text) => (true, text),
                    Err(text) => (false, text),
                };
                let text = text
                    .lines()
                    .map(|l| logs::mask(l, &masks))
                    .collect::<Vec<_>>()
                    .join("\n");
                eprintln!(
                    "panel: soundiya {tag}: {}",
                    if ok { "installed" } else { "not installed" }
                );
                *worker.panel().job.lock().unwrap() = Job {
                    busy: false,
                    tag,
                    ok: Some(ok),
                    text,
                };
                // The installed version is asked again.
                *worker.panel().releases.lock().unwrap() = None;
                *worker.panel().soundiya_version.lock().unwrap() = None;
            });
            updates(bot, false).await
        }
    }
}

fn with_job(bot: &Bot, mut view: Value) -> Value {
    view["job"] = serde_json::to_value(&*bot.panel().job.lock().unwrap()).unwrap_or_default();
    view
}

/// What GitHub said, kept `RELEASES_FOR`; `force` asks again (not sooner than `CHECK_AGAIN`).
async fn releases_view(bot: &Bot, force: bool) -> Result<Value, String> {
    let panel: &Panel = bot.panel();
    let cached = panel.releases.lock().unwrap().clone();
    if let Some((at, view)) = cached {
        let fresh = if force { CHECK_AGAIN } else { RELEASES_FOR };
        if at.elapsed() < fresh {
            return Ok(view);
        }
    }
    let Some((bot_release, soundiya_release, installed)) = bot.releases().await else {
        return Err("проверка обновлений выключена (\"updates\": false в config.json)".into());
    };
    let view = view_of(
        bot_release,
        soundiya_release,
        installed,
        bot.can_update_itself(),
        clock::now(),
    );
    *panel.releases.lock().unwrap() = Some((Instant::now(), view.clone()));
    Ok(view)
}

/// The releases as the page shows them.
fn view_of(
    bot_release: Result<BotRelease, String>,
    soundiya_release: Result<Release, String>,
    installed: Option<Installed>,
    can_update_itself: bool,
    now: u64,
) -> Value {
    let bot = match &bot_release {
        Ok(r) => json!({
            "version": VERSION,
            "tag": r.tag,
            "latest": r.tag.strip_prefix('v').unwrap_or(&r.tag),
            "url": r.url,
            "title": r.title,
            "notes": notes(&r.notes),
            "newer": selfupdate::newer(&r.tag, VERSION),
            "can": can_update_itself,
        }),
        Err(e) => json!({ "version": VERSION, "error": format!("GitHub не ответил: {e}") }),
    };
    let current = installed.as_ref().map(Installed::name);
    let soundiya = match &soundiya_release {
        Ok(r) => json!({
            "version": current,
            "tag": r.tag,
            "url": r.url,
            "newer": !installed.as_ref().is_some_and(|i| i.is(r)),
            "state": r.has_state != Some(false),
        }),
        Err(e) => json!({ "version": current, "error": format!("GitHub не ответил: {e}") }),
    };
    json!({ "bot": bot, "soundiya": soundiya, "checked": now })
}

/// A release's notes as plain lines: no headings, no markup, no «Обновиться: …».
fn notes(markdown: &str) -> Vec<String> {
    markdown
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("Обновиться"))
        .map(|l| {
            l.trim_start_matches(['-', '*', ' '])
                .replace("**", "")
                .replace('`', "")
        })
        .take(NOTE_LINES)
        .collect()
}

// ---- PIN ----

pub async fn new_pin(bot: &Bot) -> Vec<u8> {
    match bot.new_panel_pin().await {
        Ok(()) => super::http::response(
            "200 OK",
            "application/json",
            r#"{"ok":"Новый PIN — в Telegram"}"#.as_bytes(),
            &super::http::clear_cookie(),
        ),
        Err(e) => error("200 OK", &e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_notes_are_plain_lines() {
        let md = "- 📈 **Графики** за сутки: `24 ч`\n\n* Логи\n# Заголовок\nОбновиться: `/updates` → **🤖 Обновить**.\n";
        assert_eq!(notes(md), ["📈 Графики за сутки: 24 ч", "Логи"]);
        assert_eq!(notes(&"- x\n".repeat(40)).len(), NOTE_LINES);
    }

    #[test]
    fn the_releases_view() {
        let bot = BotRelease {
            tag: "v9.9.9".into(),
            url: "https://github.com/o/r/releases/tag/v9.9.9".into(),
            title: "9.9.9 — что-то".into(),
            notes: "- one\n- two".into(),
        };
        let release = Release {
            tag: "v0.1.10-bot.10".into(),
            url: "https://github.com/o/s/releases/tag/v0.1.10-bot.10".into(),
            has_state: Some(true),
        };
        let installed = Installed {
            version: "0.1.10".into(),
            release: Some("v0.1.10-bot.9".into()),
            local: false,
        };
        let v = view_of(
            Ok(bot.clone()),
            Ok(release.clone()),
            Some(installed.clone()),
            true,
            5,
        );
        assert_eq!(v["bot"]["latest"], "9.9.9");
        assert_eq!(v["bot"]["newer"], true);
        assert_eq!(v["bot"]["can"], true);
        assert_eq!(v["bot"]["notes"], json!(["one", "two"]));
        assert_eq!(v["soundiya"]["version"], "v0.1.10-bot.9");
        assert_eq!(v["soundiya"]["newer"], true);
        assert_eq!(v["checked"], 5);
        let same = Installed {
            release: Some("v0.1.10-bot.10".into()),
            ..installed
        };
        let v = view_of(Err("GitHub 403".into()), Ok(release), Some(same), false, 5);
        assert_eq!(v["soundiya"]["newer"], false);
        assert_eq!(v["bot"]["version"], VERSION);
        assert!(v["bot"]["error"].as_str().unwrap().contains("GitHub 403"));
        let v = view_of(Ok(bot), Err("timeout".into()), None, true, 5);
        assert!(v["soundiya"]["version"].is_null());
        assert!(v["soundiya"]["error"].as_str().is_some());
    }

    #[test]
    fn a_summary_of_the_hour() {
        assert_eq!(hour_summary(&[]), "точек пока нет\n");
        let p = |cpu, temp| station::Point {
            at: 0,
            cpu: Some(cpu),
            own: None,
            mem: Some(50),
            wifi: Some(-60),
            temp,
        };
        let text = hour_summary(&[p(10, Some(40.0)), p(30, Some(42.0))]);
        assert!(text.contains("процессор: 10 / 20 / 30 %\n"));
        assert!(text.contains("soundiya и бот: нет данных\n"));
        assert!(text.contains("температура: 40.0 / 41.0 / 42.0 °C\n"));
        assert!(text.contains("точек: 2"));
        assert_eq!(spoken_uptime(3 * 86400 + 7200), "3 д 2 ч");
        assert_eq!(spoken_uptime(3720), "1 ч 2 мин");
    }
}
