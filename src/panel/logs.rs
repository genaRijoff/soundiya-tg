//! The panel's «Логи»: the last lines of the bot's log and soundiya's. What is personal is
//! masked here, on the speaker, before a line reaches a browser, a report file or Telegram:
//! Telegram ids and other long numbers, names, addresses, the bot's @name, e-mail, what people
//! said to Alice, playlist names, keys, tokens and the parameters of links.
use serde::Serialize;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
};

/// Lines a page of the log shows.
pub const LINES: usize = 400;
/// How much of a log's end is read: room for `LINES` long lines.
const TAIL: u64 = 192 * 1024;
/// A longer line is cut.
const LINE_CHARS: usize = 600;

/// A line as the panel shows it.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Line {
    /// When it was written: "07:12:04" today, "17.12 07:12:04" before (soundiya's log has none).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub t: Option<String>,
    /// The line, masked.
    pub x: String,
    /// "e" an error, "w" a warning, "" anything else.
    pub l: &'static str,
}

/// What else is masked: names the bot knows (listeners', owners' first names).
#[derive(Default)]
pub struct Masks {
    pub names: Vec<String>,
}

/// The last lines of the log at `path` (a line cut off at the start of the read is dropped).
pub fn tail(path: &str) -> Result<Vec<String>, String> {
    let mut file = File::open(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!("лога пока нет ({path})"),
        _ => format!("{path}: {e}"),
    })?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    let start = size.saturating_sub(TAIL);
    file.seek(SeekFrom::Start(start))
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::with_capacity((size - start) as usize);
    file.take(TAIL)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&bytes);
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    if start > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    Ok(lines)
}

/// The lines to show: masked, with their time and level, those that have `query` (in any
/// case), only errors and warnings if `problems`, the last `n`.
pub fn view(
    raw: &[String],
    masks: &Masks,
    today: &str,
    query: &str,
    problems: bool,
    n: usize,
) -> Vec<Line> {
    let query = query.trim().to_lowercase();
    let mut lines: Vec<Line> = raw
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| line(l, masks, today))
        .filter(|l| !problems || !l.l.is_empty())
        .filter(|l| {
            query.is_empty()
                || l.x.to_lowercase().contains(&query)
                || l.t.as_deref().is_some_and(|t| t.contains(&query))
        })
        .collect();
    let skip = lines.len().saturating_sub(n);
    lines.drain(..skip);
    lines
}

/// One line of a log, ready to show.
pub fn line(raw: &str, masks: &Masks, today: &str) -> Line {
    let clean: String = raw
        .chars()
        .map(|c| if c.is_control() && c != '\t' { ' ' } else { c })
        .collect();
    let (stamp, text) = split_stamp(&clean);
    let mut x = mask(text, masks);
    if x.chars().count() > LINE_CHARS {
        x = x.chars().take(LINE_CHARS).collect::<String>() + "…";
    }
    let t = stamp.map(|(date, time)| {
        if date == today {
            time.to_owned()
        } else {
            format!("{}.{} {time}", &date[8..10], &date[5..7])
        }
    });
    Line { t, l: level(&x), x }
}

/// "2026-12-18 07:12:04 rest" → (("2026-12-18", "07:12:04"), "rest").
fn split_stamp(line: &str) -> (Option<(&str, &str)>, &str) {
    let b = line.as_bytes();
    let digits = |r: std::ops::Range<usize>| r.into_iter().all(|i| b[i].is_ascii_digit());
    let stamped = b.len() >= 20
        && digits(0..4)
        && b[4] == b'-'
        && digits(5..7)
        && b[7] == b'-'
        && digits(8..10)
        && b[10] == b' '
        && digits(11..13)
        && b[13] == b':'
        && digits(14..16)
        && b[16] == b':'
        && digits(17..19)
        && b[19] == b' ';
    if stamped {
        (Some((&line[..10], &line[11..19])), &line[20..])
    } else {
        (None, line)
    }
}

/// How bad a line looks.
fn level(text: &str) -> &'static str {
    const ERRORS: [&str; 22] = [
        "error",
        "failed",
        "failure",
        "cannot",
        "can't",
        "could not",
        "panicked",
        "refused",
        "denied",
        "rejected",
        "invalid",
        "unavailable",
        "not found",
        "no answer",
        "broke off",
        "exhausted",
        "timed out",
        "http 4",
        "http 5",
        "не удалось",
        "ошибк",
        "не получилось",
    ];
    const WARNINGS: [&str; 9] = [
        "retrying",
        "stale",
        "skipped",
        "too many",
        "rate limit",
        "unplayable",
        "warning",
        "anonymously",
        "never finished",
    ];
    let t = text.to_lowercase();
    if t.contains("retrying") {
        "w"
    } else if ERRORS.iter().any(|w| t.contains(w)) {
        "e"
    } else if WARNINGS.iter().any(|w| t.contains(w)) {
        "w"
    } else {
        ""
    }
}

/// The line with everything personal masked.
pub fn mask(text: &str, masks: &Masks) -> String {
    let text = said(text);
    let text = links(&text);
    let text = mails_and_handles(&text);
    let text = addresses(&text);
    let text = words(&text);
    names(&text, &masks.names)
}

/// "41 знак", "42 знака", "45 знаков".
fn signs(n: usize) -> String {
    let word = match (n % 10, n % 100) {
        (1, r) if r != 11 => "знак",
        (2..=4, r) if !(12..=14).contains(&r) => "знака",
        _ => "знаков",
    };
    format!("{n} {word}")
}

/// What people said and named, in soundiya's lines: `say: '…'`, `voice: heard '…' -> Intent`,
/// `playlist: … (N tracks)`, `link: …`, `account: …`.
fn said(text: &str) -> String {
    let hidden = |words: &str| format!("«фраза скрыта, {}»", signs(words.chars().count()));
    if let Some(rest) = text.strip_prefix("say: '")
        && let Some(end) = rest.rfind('\'')
    {
        return format!("say: {}{}", hidden(&rest[..end]), &rest[end + 1..]);
    }
    if let Some(at) = text.find("heard '") {
        let rest = &text[at + 7..];
        let (words, after) = match rest.rfind("' -> ") {
            Some(end) => (&rest[..end], &rest[end + 5..]),
            None => (rest.trim_end_matches('\''), ""),
        };
        let intent: String = after
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        let tail = if intent.is_empty() {
            String::new()
        } else {
            format!(" -> {intent}")
        };
        return format!("{}heard {}{tail}", &text[..at], hidden(words));
    }
    for prefix in ["playlist: ", "link: "] {
        if let Some(rest) = text.strip_prefix(prefix) {
            let count = rest
                .rfind(" (")
                .filter(|_| rest.ends_with(" tracks)"))
                .map_or("", |at| &rest[at..]);
            return format!("{prefix}«название скрыто»{count}");
        }
    }
    if let Some(at) = text.find("account: ") {
        let rest = &text[at + 9..];
        if !rest.starts_with("anonymous") && !rest.starts_with("FAILED") {
            return format!("{}account: •••", &text[..at]);
        }
    }
    text.to_owned()
}

/// Links keep where they go, not what they carry: `https://host/path?…`.
fn links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let scheme_start = rest[..at]
            .rfind(|c: char| !c.is_ascii_alphabetic())
            .map_or(0, |i| i + 1);
        let scheme = &rest[scheme_start..at];
        let end = rest[at..]
            .find(|c: char| c.is_whitespace() || "\"'<>()[]{}`".contains(c))
            .map_or(rest.len(), |e| at + e);
        out.push_str(&rest[..at]);
        let url = &rest[at..end];
        if matches!(scheme, "http" | "https" | "ws" | "wss") {
            // No user:password@ either.
            let url = match (url[3..].find('@'), url[3..].find('/')) {
                (Some(a), Some(s)) if a < s => format!("://•••@{}", &url[3 + a + 1..]),
                (Some(a), None) => format!("://•••@{}", &url[3 + a + 1..]),
                _ => url.to_owned(),
            };
            match url.find(['?', '#']) {
                Some(q) => {
                    out.push_str(&url[..q]);
                    out.push_str("?…");
                }
                None => out.push_str(&url),
            }
        } else {
            out.push_str(url);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

fn word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `name@host.org` → `•••@•••`; `@botname` → `@•••`.
fn mails_and_handles(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('@') {
        let before = &rest[..at];
        let local_start = before
            .rfind(|c: char| !(word_char(c) || ".%+-".contains(c)))
            .map_or(0, |i| {
                i + before[i..].chars().next().map_or(1, char::len_utf8)
            });
        let after = &rest[at + 1..];
        let domain_len = after
            .find(|c: char| !(word_char(c) || c == '.' || c == '-'))
            .unwrap_or(after.len());
        let domain = after[..domain_len].trim_end_matches('.');
        let is_mail = local_start < at
            && domain.contains('.')
            && domain
                .rsplit('.')
                .next()
                .is_some_and(|tld| tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()));
        if is_mail {
            out.push_str(&before[..local_start]);
            out.push_str("•••@•••");
            rest = &after[domain.len()..];
            continue;
        }
        let handle_len = after.find(|c: char| !word_char(c)).unwrap_or(after.len());
        let handle = &after[..handle_len];
        let starts_word = before.chars().next_back().is_none_or(|c| !word_char(c));
        if starts_word && handle.len() >= 3 && handle.starts_with(|c: char| c.is_ascii_alphabetic())
        {
            out.push_str(before);
            out.push_str("@•••");
            rest = &after[handle_len..];
        } else {
            out.push_str(&rest[..=at]);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// IPv4 addresses but the speaker's own (127.x, 0.0.0.0): `•••.23`, the last part kept.
fn addresses(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(|c: char| c.is_ascii_digit()) {
        let len = rest[start..]
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len() - start);
        let run = rest[start..start + len].trim_end_matches('.');
        let joined = start > 0 && rest[..start].ends_with(|c: char| word_char(c) || c == '.');
        let parts: Vec<&str> = run.split('.').collect();
        let is_ip = !joined
            && parts.len() == 4
            && parts
                .iter()
                .all(|p| (1..=3).contains(&p.len()) && p.parse::<u16>().is_ok_and(|v| v <= 255));
        out.push_str(&rest[..start]);
        if is_ip && parts[0] != "127" && run != "0.0.0.0" {
            out.push_str("•••.");
            out.push_str(parts[3]);
        } else {
            out.push_str(run);
        }
        rest = &rest[start + run.len()..];
    }
    out.push_str(rest);
    out
}

/// Runs of letters, digits, `_` and `-`: a bot token (`123456789:AA…`) → `•••`, a Gemini key
/// → `…a1b2`, a long mix of letters and digits (a token, an id) → `•••`, a number of six digits
/// or more (a Telegram id) → `•••42`.
fn words(text: &str) -> String {
    let is_word = |c: char| word_char(c) || c == '-';
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(is_word) {
        let len = rest[start..]
            .find(|c: char| !is_word(c))
            .unwrap_or(rest.len() - start);
        let run = &rest[start..start + len];
        out.push_str(&rest[..start]);
        let after = &rest[start + len..];
        // A bot token: digits, ':', then a long secret ("bot" before it in its address).
        let id_len = run.len() - run.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        if (6..=12).contains(&id_len)
            && let Some(secret) = after.strip_prefix(':')
        {
            let n = secret.find(|c: char| !is_word(c)).unwrap_or(secret.len());
            if n >= 30 {
                out.push_str(&run[..run.len() - id_len]);
                out.push_str("•••");
                rest = &secret[n..];
                continue;
            }
        }
        let digits = run.bytes().filter(u8::is_ascii_digit).count();
        let letters = run.bytes().filter(u8::is_ascii_alphabetic).count();
        if run.starts_with("AIza") && run.len() >= 30 {
            out.push_str(&crate::ask::keys::mask(run));
        } else if digits == run.len() && run.len() >= 6 {
            out.push_str("•••");
            out.push_str(&run[run.len() - 2..]);
        } else if run.len() >= 24 && digits >= 2 && letters >= 2 {
            out.push_str("•••");
        } else {
            out.push_str(run);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// The names the bot knows → `[имя]`, in any case.
fn names(text: &str, names: &[String]) -> String {
    let mut text = text.to_owned();
    for name in names {
        let letters: String = name.chars().filter(|c| c.is_alphabetic()).collect();
        for name in [name.trim(), letters.as_str()] {
            if name.chars().count() < 2 {
                continue;
            }
            text = replace_any_case(&text, name, "[имя]");
        }
    }
    text
}

fn replace_any_case(text: &str, what: &str, with: &str) -> String {
    let lower = text.to_lowercase();
    let what = what.to_lowercase();
    // Lower case of some letters is longer or shorter: then only the exact spelling.
    if lower.len() != text.len() {
        return text.replace(&what, with);
    }
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    while let Some(at) = lower[from..].find(&what) {
        let at = from + at;
        out.push_str(&text[from..at]);
        out.push_str(with);
        from = at + what.len();
    }
    out.push_str(&text[from..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn masks() -> Masks {
        Masks {
            names: vec!["Маша🌸".into(), "Oleg".into()],
        }
    }

    #[test]
    fn personal_things_are_masked() {
        let m = masks();
        let cases = [
            (
                "bot: 0.1.27, running as @some_home_bot",
                "bot: 0.1.27, running as @•••",
            ),
            (
                "bot: access request from user 5123456742",
                "bot: access request from user •••42",
            ),
            (
                "telegram: card for 87654321: Bad Request",
                "telegram: card for •••21: Bad Request",
            ),
            (
                "panel: signed in from 192.168.1.23",
                "panel: signed in from •••.23",
            ),
            (
                "bypass: Alt via 127.0.0.1:41234",
                "bypass: Alt via 127.0.0.1:41234",
            ),
            (
                "ask: key …a1b2 added in the panel",
                "ask: key …a1b2 added in the panel",
            ),
            (
                "gemini: AIzaSyB-goodgoodgoodgoodgoodgoodgoo02 refused",
                "gemini: …oo02 refused",
            ),
            (
                "telegram: error for url (https://api.telegram.org/bot123456789:AAbbCCddEEffGGhhIIjjKKllMMnnOOpp_-/getUpdates)",
                "telegram: error for url (https://api.telegram.org/bot•••/getUpdates)",
            ),
            (
                "live: wss://generativelanguage.googleapis.com/ws/x?key=AIzaSecret&alt=1 closed",
                "live: wss://generativelanguage.googleapis.com/ws/x?… closed",
            ),
            ("mail me@example.org now", "mail •••@••• now"),
            (
                "say: 'Маше привет, буду в 7'",
                "say: «фраза скрыта, 21 знак»",
            ),
            (
                "voice: heard 'передай Маше что я скоро' -> Message { to: \"Маше\" }",
                "voice: heard «фраза скрыта, 24 знака» -> Message",
            ),
            (
                "playlist: Песни для Миланы (12 tracks)",
                "playlist: «название скрыто» (12 tracks)",
            ),
            ("5. account: someone_real", "5. account: •••"),
            ("5. account: anonymous mode", "5. account: anonymous mode"),
            (
                "speaker: passed a message on to Маша🌸",
                "speaker: passed a message on to [имя]",
            ),
            ("hello OLEG and маша", "hello [имя] and [имя]"),
            ("session a3f9c2d1e8b74f6a9c0d2e4f6a8b0c1d", "session •••"),
            (
                "player: track at 48000 Hz, device stays at 44100 Hz",
                "player: track at 48000 Hz, device stays at 44100 Hz",
            ),
            (
                "version 0.1.10-bot.9 and 1.2.3",
                "version 0.1.10-bot.9 and 1.2.3",
            ),
            ("youtube: liked dQw4w9WgXcQ", "youtube: liked dQw4w9WgXcQ"),
        ];
        for (raw, want) in cases {
            assert_eq!(mask(raw, &m), want, "{raw}");
        }
    }

    #[test]
    fn lines_get_their_time_and_level() {
        let m = Masks::default();
        let l = line(
            "2026-12-18 07:12:04 ask: no answer: Limit",
            &m,
            "2026-12-18",
        );
        assert_eq!(l.t.as_deref(), Some("07:12:04"));
        assert_eq!(l.x, "ask: no answer: Limit");
        assert_eq!(l.l, "e");
        let l = line(
            "2026-12-17 23:59:59 telegram: timed out; retrying in 5 s",
            &m,
            "2026-12-18",
        );
        assert_eq!(l.t.as_deref(), Some("17.12 23:59:59"));
        assert_eq!(l.l, "w");
        let l = line("panel: listening on port 8765\u{1b}[0m", &m, "2026-12-18");
        assert_eq!(l.t, None);
        assert_eq!(l.l, "");
        assert!(!l.x.contains('\u{1b}'));
        assert_eq!(
            line(&"й".repeat(700), &m, "").x.chars().count(),
            LINE_CHARS + 1
        );
    }

    #[test]
    fn the_view_filters_and_keeps_the_last() {
        let raw: Vec<String> = [
            "2026-12-18 07:00:00 a: one",
            "",
            "2026-12-18 07:00:01 b: failed twice",
            "2026-12-18 07:00:02 c: ok from 192.168.1.9",
            "2026-12-18 07:00:03 d: retrying",
        ]
        .map(String::from)
        .to_vec();
        let m = Masks::default();
        let all = view(&raw, &m, "2026-12-18", "", false, 10);
        assert_eq!(all.len(), 4);
        assert_eq!(
            view(&raw, &m, "2026-12-18", "", false, 2)[0].x,
            "c: ok from •••.9"
        );
        let problems = view(&raw, &m, "2026-12-18", "", true, 10);
        assert_eq!(problems.iter().map(|l| l.l).collect::<Vec<_>>(), ["e", "w"]);
        assert_eq!(view(&raw, &m, "2026-12-18", "FAILED", false, 10).len(), 1);
        // The masked text is searched: the address is not found by its hidden part.
        assert!(view(&raw, &m, "2026-12-18", "192.168", false, 10).is_empty());
        assert_eq!(view(&raw, &m, "2026-12-18", "07:00:03", false, 10).len(), 1);
    }

    #[test]
    fn the_tail_of_a_long_log() {
        let dir = std::env::temp_dir().join(format!("sdy-logs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("log");
        let line = "x".repeat(99) + "\n";
        std::fs::write(&path, line.repeat(3000)).unwrap();
        let lines = tail(path.to_str().unwrap()).unwrap();
        // The first, cut, line is dropped.
        let cut = (100 - (300_000 - TAIL as usize) % 100) % 100;
        assert_eq!(lines.len(), (TAIL as usize - cut) / 100);
        assert!(lines.iter().all(|l| l.len() == 99));
        std::fs::write(&path, "a\nb\n").unwrap();
        assert_eq!(tail(path.to_str().unwrap()).unwrap(), ["a", "b"]);
        assert!(
            tail(dir.join("none").to_str().unwrap())
                .unwrap_err()
                .contains("лога пока нет")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
