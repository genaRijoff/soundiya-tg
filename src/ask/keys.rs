//! Gemini API keys and the pool that picks one for each answer.
//!
//! The keys live in `gemini-keys.json` next to config.json (0600). They are added and removed
//! over SSH (`soundiya-tg gemini add`), never through Telegram, so a key is never in a chat.
//! Limits are per Google Cloud project, so only keys of different projects add up.
//!
//! A key that hits a limit is left out until the limit resets: a minute for the per-minute
//! limit, midnight Pacific time for the daily one. Long pauses go to `gemini-limits.json`, so a
//! restart (the nightly reboot) does not spend a request on a key that is used up for the day.
use super::clock;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};

pub const MAX_KEYS: usize = 20;
/// Pauses longer than this survive a restart.
const PERSIST_FROM: u64 = 10 * 60;

/// A Google API key: letters, digits and `-_.`, of a sane length (keys are 39 characters now,
/// newer formats are longer).
pub fn valid_key(key: &str) -> bool {
    (30..=200).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// "…a1b2": enough to tell keys apart, nothing to use.
pub fn mask(key: &str) -> String {
    let tail: String = key
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("…{tail}")
}

/// What `gemini-limits.json` knows a key by: a 64-bit FNV-1a hash, not the key.
fn fingerprint(key: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in key.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

#[derive(Default, Serialize, Deserialize)]
struct KeyFile {
    #[serde(default)]
    keys: Vec<String>,
}

fn write_private(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// The keys in the file; none when there is no file yet. A file others may read is refused:
/// whoever reads it spends the owner's quota.
pub fn load(path: &Path) -> Result<Vec<String>, String> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    if meta.permissions().mode() & 0o077 != 0 {
        return Err(format!(
            "{} is readable by others; run: chmod 600 {0}",
            path.display()
        ));
    }
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let file: KeyFile =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut keys: Vec<String> = Vec::new();
    for key in file.keys {
        let key = key.trim().to_owned();
        if valid_key(&key) && !keys.contains(&key) && keys.len() < MAX_KEYS {
            keys.push(key);
        }
    }
    Ok(keys)
}

fn save(path: &Path, keys: &[String]) -> Result<(), String> {
    let text = serde_json::to_string_pretty(&KeyFile {
        keys: keys.to_vec(),
    })
    .map_err(|e| e.to_string())?;
    write_private(path, &text)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Added {
    /// Its place in the list, from 1.
    New(usize),
    Already(usize),
}

pub fn add(path: &Path, key: &str) -> Result<Added, String> {
    let key = key.trim();
    if !valid_key(key) {
        return Err("это не похоже на ключ Gemini API (AIza… из Google AI Studio)".into());
    }
    let mut keys = load(path)?;
    if let Some(i) = keys.iter().position(|k| k == key) {
        return Ok(Added::Already(i + 1));
    }
    if keys.len() >= MAX_KEYS {
        return Err(format!("уже {MAX_KEYS} ключей — сначала удалите лишний"));
    }
    keys.push(key.to_owned());
    save(path, &keys)?;
    Ok(Added::New(keys.len()))
}

/// Removes key number `number` (from 1); its mask.
pub fn remove(path: &Path, number: usize) -> Result<String, String> {
    let mut keys = load(path)?;
    if number == 0 || number > keys.len() {
        return Err(format!("нет ключа №{number}"));
    }
    let key = keys.remove(number - 1);
    save(path, &keys)?;
    Ok(mask(&key))
}

/// Why a key, or a key with one model, is left out for a while.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Limit {
    /// The per-minute limit.
    Minute,
    /// The daily limit: until midnight Pacific time.
    Day,
    /// A limit Google did not name.
    Quota,
    /// Google does not accept the key at all.
    Invalid,
    /// The key is valid but refused (the API is off for its project, a blocked region, …).
    Denied,
    /// This model is not available with this key.
    Model,
}

impl Limit {
    /// In a few words, for `/admin` and `soundiya-tg gemini list`.
    pub fn text(self) -> &'static str {
        match self {
            Limit::Minute => "минутный лимит",
            Limit::Day => "лимит на сегодня",
            Limit::Quota => "лимит",
            Limit::Invalid => "ключ не принят Google",
            Limit::Denied => "доступ запрещён",
            Limit::Model => "модель недоступна",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Pause {
    key: String,
    /// `*`: every model.
    model: String,
    until: u64,
    limit: Limit,
}

#[derive(Default, Serialize, Deserialize)]
struct LimitsFile {
    #[serde(default)]
    pauses: Vec<Pause>,
}

/// One key as `/admin` and `soundiya-tg gemini list` show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyStatus {
    pub mask: String,
    /// The pause that leaves the key out for every model, if any: why and until when.
    pub paused: Option<(Limit, u64)>,
    /// Models left out for this key (`Day`, `Minute`, …), named.
    pub models: Vec<(String, Limit, u64)>,
}

/// Why no key is left for a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Empty {
    NoKeys,
    /// Every key is at a limit (the soonest one ends at the given time).
    Limits(u64),
    /// No key is accepted.
    Refused,
    /// Keys are accepted, but none of the models is available with them.
    Unavailable,
}

pub struct Pool {
    keys_path: PathBuf,
    limits_path: PathBuf,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    keys: Vec<String>,
    /// The key file as last read: modification time and length.
    stamp: Option<(Option<SystemTime>, u64)>,
    load_error: Option<String>,
    pauses: Vec<Pause>,
}

impl Pool {
    pub fn new(keys_path: PathBuf, limits_path: PathBuf) -> Self {
        let pauses = fs::read_to_string(&limits_path)
            .ok()
            .and_then(|text| serde_json::from_str::<LimitsFile>(&text).ok())
            .map(|file| file.pauses)
            .unwrap_or_default();
        Self {
            keys_path,
            limits_path,
            inner: Mutex::new(Inner {
                pauses,
                ..Inner::default()
            }),
        }
    }

    /// Rereads the key file when it changed (keys are added over SSH while the bot runs) and
    /// forgets pauses that ended or belong to keys no longer there.
    fn refresh(&self, inner: &mut Inner, now: u64) {
        let stamp = fs::metadata(&self.keys_path)
            .ok()
            .map(|m| (m.modified().ok(), m.len()));
        if stamp != inner.stamp {
            inner.stamp = stamp;
            match load(&self.keys_path) {
                Ok(keys) => {
                    inner.keys = keys;
                    inner.load_error = None;
                }
                Err(e) => {
                    eprintln!("gemini: {e}");
                    inner.keys.clear();
                    inner.load_error = Some(e);
                }
            }
        }
        let known: Vec<String> = inner.keys.iter().map(|k| fingerprint(k)).collect();
        let before = inner.pauses.len();
        inner
            .pauses
            .retain(|p| p.until > now && known.contains(&p.key));
        if inner.pauses.len() != before {
            self.persist(inner);
        }
    }

    /// Writes down the pauses that matter after a restart: the long ones.
    fn persist(&self, inner: &Inner) {
        let now = clock::now();
        let file = LimitsFile {
            pauses: inner
                .pauses
                .iter()
                .filter(|p| p.until.saturating_sub(now) >= PERSIST_FROM)
                .cloned()
                .collect(),
        };
        if let Ok(text) = serde_json::to_string(&file)
            && let Err(e) = write_private(&self.limits_path, &text)
        {
            eprintln!("gemini: {e}");
        }
    }

    fn paused(inner: &Inner, key: &str, model: &str, now: u64) -> Option<(Limit, u64)> {
        let fp = fingerprint(key);
        inner
            .pauses
            .iter()
            .filter(|p| p.key == fp && (p.model == "*" || p.model == model) && p.until > now)
            .map(|p| (p.limit, p.until))
            .max_by_key(|(_, until)| *until)
    }

    /// Keys with `model` that may be tried now, in their order in the file.
    pub fn keys_for(&self, model: &str) -> Vec<String> {
        let now = clock::now();
        let mut inner = self.inner.lock().unwrap();
        self.refresh(&mut inner, now);
        inner
            .keys
            .iter()
            .filter(|key| Self::paused(&inner, key, model, now).is_none())
            .cloned()
            .collect()
    }

    /// Why `keys_for` found nothing for any of `models`.
    pub fn why_empty(&self, models: &[&str]) -> Empty {
        let now = clock::now();
        let mut inner = self.inner.lock().unwrap();
        self.refresh(&mut inner, now);
        if inner.keys.is_empty() {
            return Empty::NoKeys;
        }
        let mut soonest: Option<u64> = None;
        let mut refused = 0;
        for key in &inner.keys {
            let mut key_refused = false;
            for model in models {
                match Self::paused(&inner, key, model, now) {
                    Some((Limit::Invalid | Limit::Denied, _)) => key_refused = true,
                    Some((Limit::Model, _)) | None => {}
                    Some((_, until)) => soonest = Some(soonest.map_or(until, |s| s.min(until))),
                }
            }
            refused += usize::from(key_refused);
        }
        match soonest {
            Some(until) => Empty::Limits(until),
            None if refused == inner.keys.len() => Empty::Refused,
            None => Empty::Unavailable,
        }
    }

    /// Leaves `key` (with `model`, or with every model for `None`) out until `until`.
    pub fn pause(&self, key: &str, model: Option<&str>, limit: Limit, until: u64) {
        let now = clock::now();
        let mut inner = self.inner.lock().unwrap();
        let (fp, model) = (fingerprint(key), model.unwrap_or("*").to_owned());
        inner.pauses.retain(|p| !(p.key == fp && p.model == model));
        inner.pauses.push(Pause {
            key: fp,
            model,
            until,
            limit,
        });
        if until.saturating_sub(now) >= PERSIST_FROM {
            self.persist(&inner);
        }
    }

    /// A request went through: whatever paused this key with this model is over.
    pub fn worked(&self, key: &str, model: &str) {
        let mut inner = self.inner.lock().unwrap();
        let fp = fingerprint(key);
        let before = inner.pauses.len();
        inner
            .pauses
            .retain(|p| !(p.key == fp && (p.model == model || p.model == "*")));
        if inner.pauses.len() != before {
            self.persist(&inner);
        }
    }

    pub fn status(&self) -> (Vec<KeyStatus>, Option<String>) {
        let now = clock::now();
        let mut inner = self.inner.lock().unwrap();
        self.refresh(&mut inner, now);
        let list = inner
            .keys
            .iter()
            .map(|key| {
                let fp = fingerprint(key);
                let mine: Vec<&Pause> = inner
                    .pauses
                    .iter()
                    .filter(|p| p.key == fp && p.until > now)
                    .collect();
                KeyStatus {
                    mask: mask(key),
                    paused: mine
                        .iter()
                        .find(|p| p.model == "*")
                        .map(|p| (p.limit, p.until)),
                    models: mine
                        .iter()
                        .filter(|p| p.model != "*")
                        .map(|p| (p.model.clone(), p.limit, p.until))
                        .collect(),
                }
            })
            .collect();
        (list, inner.load_error.clone())
    }

    pub fn path(&self) -> &Path {
        &self.keys_path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("soundiya-tg-{name}-{}.json", std::process::id()))
    }
    const A: &str = "AIzaSyA-aaaaaaaaaaaaaaaaaaaaaaaaaaaaa01";
    const B: &str = "AIzaSyB-bbbbbbbbbbbbbbbbbbbbbbbbbbbbb02";

    #[test]
    fn keys_are_checked_masked_and_kept_private() {
        assert!(valid_key(A));
        for bad in [
            "",
            "short",
            "AIza key with spaces aaaaaaaaaaaaaaaaaa",
            &"x".repeat(201),
        ] {
            assert!(!valid_key(bad), "{bad}");
        }
        assert_eq!(mask(A), "…aa01");
        assert_ne!(fingerprint(A), fingerprint(B));
        assert!(!fingerprint(A).contains("AIza"));
        let path = temp("keys");
        let _ = fs::remove_file(&path);
        assert_eq!(load(&path), Ok(Vec::new()));
        assert_eq!(add(&path, &format!("  {A}\n")), Ok(Added::New(1)));
        assert_eq!(add(&path, A), Ok(Added::Already(1)));
        assert_eq!(add(&path, B), Ok(Added::New(2)));
        assert!(add(&path, "not a key").is_err());
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(load(&path).unwrap(), [A, B]);
        assert_eq!(remove(&path, 1), Ok("…aa01".into()));
        assert!(remove(&path, 5).is_err());
        assert!(remove(&path, 0).is_err());
        assert_eq!(load(&path).unwrap(), [B]);
        // Readable by others: refused.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(load(&path).unwrap_err().contains("chmod 600"));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn the_file_is_cleaned_of_junk_and_bounded() {
        let path = temp("junk");
        let mut keys: Vec<String> = vec![A.into(), A.into(), "bad".into()];
        keys.extend((0..30).map(|n| format!("AIzaSyC-cccccccccccccccccccccccccc{n:04}")));
        write_private(&path, &serde_json::json!({ "keys": keys }).to_string()).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.len(), MAX_KEYS);
        assert_eq!(loaded[0], A);
        assert_eq!(loaded.iter().filter(|k| k.as_str() == A).count(), 1);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn spent_keys_are_skipped_until_their_limit_resets() {
        let (keys, limits) = (temp("pool-keys"), temp("pool-limits"));
        let _ = fs::remove_file(&keys);
        let _ = fs::remove_file(&limits);
        let pool = Pool::new(keys.clone(), limits.clone());
        assert_eq!(pool.why_empty(&["m"]), Empty::NoKeys);
        add(&keys, A).unwrap();
        add(&keys, B).unwrap();
        // Keys added while running are picked up.
        assert_eq!(pool.keys_for("m"), [A, B]);
        let now = clock::now();
        pool.pause(A, Some("m"), Limit::Minute, now + 60);
        assert_eq!(pool.keys_for("m"), [B]);
        assert_eq!(pool.keys_for("other"), [A, B]);
        // A short pause is not written down; a daily one is.
        assert!(!limits.exists());
        pool.pause(B, Some("m"), Limit::Day, now + 3600);
        assert!(pool.keys_for("m").is_empty());
        assert_eq!(pool.why_empty(&["m"]), Empty::Limits(now + 60));
        assert!(limits.exists());
        assert!(!fs::read_to_string(&limits).unwrap().contains("AIza"));
        // A restart remembers the daily pause, not the per-minute one.
        let again = Pool::new(keys.clone(), limits.clone());
        assert_eq!(again.keys_for("m"), [A]);
        // Success ends a pause.
        again.worked(B, "m");
        assert_eq!(again.keys_for("m"), [A, B]);
        // A refused key is left out for every model; nothing but refusals: Refused.
        again.pause(A, None, Limit::Invalid, u64::MAX);
        again.pause(B, None, Limit::Denied, now + 3600);
        assert!(again.keys_for("other").is_empty());
        assert_eq!(again.why_empty(&["other"]), Empty::Refused);
        // Models missing with a working key: Unavailable.
        let models_only = Pool::new(keys.clone(), temp("pool-limits-2"));
        models_only.pause(A, Some("x"), Limit::Model, now + 3600);
        models_only.pause(B, Some("x"), Limit::Model, now + 3600);
        assert_eq!(models_only.why_empty(&["x"]), Empty::Unavailable);
        let _ = fs::remove_file(temp("pool-limits-2"));
        let (status, error) = again.status();
        assert_eq!(error, None);
        assert_eq!(status[0].mask, "…aa01");
        assert_eq!(status[0].paused, Some((Limit::Invalid, u64::MAX)));
        // Removing a key forgets its pauses.
        remove(&keys, 1).unwrap();
        assert_eq!(again.status().0.len(), 1);
        let _ = fs::remove_file(&keys);
        let _ = fs::remove_file(&limits);
    }
}
