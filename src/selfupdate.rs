//! The bot updates itself from its own GitHub releases when an owner presses the button.
//!
//! The running bot downloads the release package and its SHA256SUMS, checks them and that the
//! new binary runs on this station, saves the installed files to `prev/` and leaves a note next
//! to them. Then a watchdog script, in its own session, runs the new package's install.sh (which
//! stops this bot and starts the new one) and waits for the new bot to report that it reached
//! Telegram. With no word in time it puts the saved files back with their own install.sh. The
//! bot that runs afterwards reads the note and tells the owner how it went.
use crate::{VERSION, config::Config, updates, updates::GitHub};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::Path,
    process::Stdio,
    time::Duration,
};

pub const INSTALL_DIR: &str = "/data/opt/soundiya-tg";
/// Where the package is checked and unpacked (RAM).
const STAGE: &str = "/tmp/soundiya-tg-self";
/// The watchdog's log, and install.sh's output.
pub const LOG: &str = "/tmp/soundiya-tg-self.log";
/// In the install folder: what is being installed, for whom to report.
const NOTE: &str = "self-update.json";
/// Written by the new bot once it reached Telegram.
const OK: &str = "self-update.ok";
/// Written by the watchdog before it puts the previous version back: why.
const FAILED: &str = "self-update.failed";
/// What install.sh puts into the install folder.
const FILES: [&str; 6] = [
    "soundiya-tg",
    "run.sh",
    "start.sh",
    "stop.sh",
    "install.sh",
    "S99soundiya-tg",
];
/// A note this old is from an update that never finished (say, a reboot in the middle).
const STALE: Duration = Duration::from_secs(30 * 60);

/// The release asset with the bot (`scripts/package-arm.sh`, the release workflow).
pub fn package(tag: &str) -> String {
    format!("soundiya-tg-armv7-{tag}.tar.gz")
}

/// A version as releases name it: "0.1.20", "v0.1.20", "0.1.20-test.3".
fn parse(version: &str) -> Option<([u64; 3], Option<&str>)> {
    let version = version.strip_prefix('v').unwrap_or(version);
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    let mut parts = core.split('.').map(|part| part.parse::<u64>().ok());
    let numbers = [parts.next()??, parts.next()??, parts.next()??];
    if parts.next().is_some() || pre.is_some_and(str::is_empty) {
        return None;
    }
    Some((numbers, pre))
}

/// Whether `candidate` is a later version than `current`; a release is later than its test
/// builds ("0.1.20" after "0.1.20-test.3").
pub fn newer(candidate: &str, current: &str) -> bool {
    match (parse(candidate), parse(current)) {
        (Some((a, a_pre)), Some((b, b_pre))) => match a.cmp(&b) {
            Ordering::Greater => true,
            Ordering::Less => false,
            Ordering::Equal => a_pre.is_none() && b_pre.is_some(),
        },
        _ => false,
    }
}

/// What is being installed and where to report how it went.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub from: String,
    pub to: String,
    pub chat: i64,
    pub message: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// This bot is the new version.
    Updated(Note),
    /// The new version did not come up and this, the previous one, was put back: why.
    RolledBack(Note, String),
}

/// Whether this process is the installed bot: only that one can replace itself.
pub fn installed(dir: &str) -> bool {
    let installed = fs::canonicalize(Path::new(dir).join("soundiya-tg"));
    let running = std::env::current_exe().and_then(fs::canonicalize);
    matches!((running, installed), (Ok(a), Ok(b)) if a == b)
}

/// Starts the update to release `tag`, reporting later to `message` in `chat`. When this
/// returns `Ok` (the version installed), install.sh is about to stop this bot.
pub async fn start(
    github: &GitHub,
    config: &Config,
    tag: &str,
    chat: i64,
    message: i64,
) -> Result<String, String> {
    let to = tag.strip_prefix('v').unwrap_or(tag);
    if !updates::valid_tag(tag) || parse(to).is_none() {
        return Err("непонятная версия".into());
    }
    if !newer(to, VERSION) {
        return Err(format!("{to} не новее этой версии ({VERSION})"));
    }
    if !installed(&config.install_dir) {
        return Err(format!(
            "этот бот запущен не из {}: обнови его через install.sh",
            config.install_dir
        ));
    }
    let _ = fs::remove_dir_all(STAGE);
    fs::DirBuilder::new()
        .mode(0o700)
        .create(STAGE)
        .map_err(|e| format!("{STAGE}: {e}"))?;
    let dir = Path::new(&config.install_dir);
    let ready = prepare(github, tag, to).await.and_then(|()| {
        backup(dir)?;
        for stale in [OK, FAILED] {
            let _ = fs::remove_file(dir.join(stale));
        }
        let note = Note {
            from: VERSION.to_owned(),
            to: to.to_owned(),
            chat,
            message,
        };
        write_private(
            &dir.join(NOTE),
            &serde_json::to_string(&note).unwrap_or_default(),
        )?;
        spawn_watchdog(config, to)
    });
    if ready.is_err() {
        let _ = fs::remove_dir_all(STAGE);
        let _ = fs::remove_dir_all(dir.join("prev"));
        let _ = fs::remove_file(dir.join(NOTE));
    }
    ready.map(|()| to.to_owned())
}

/// Downloads the package of `tag` into the stage folder and checks it with the station's own
/// tools: the SHA-256 of the archive and of every file in it, only `soundiya-tg/…` inside, all
/// the files install.sh needs, and that the new binary runs here and is version `to`.
async fn prepare(github: &GitHub, tag: &str, to: &str) -> Result<(), String> {
    let package = package(tag);
    let download = |e: String| format!("не скачалось: {e}");
    let sums = github.bot_file(tag, "SHA256SUMS").await.map_err(download)?;
    let sums = String::from_utf8(sums).map_err(|_| "SHA256SUMS — не текст".to_owned())?;
    check_sums(&sums, &package)?;
    let body = github.bot_file(tag, &package).await.map_err(download)?;
    let stage = Path::new(STAGE);
    fs::write(stage.join(&package), body)
        .and_then(|()| fs::write(stage.join("SHA256SUMS"), &sums))
        .map_err(|e| format!("{STAGE}: {e}"))?;
    let files = FILES.join(" ");
    // A fixed script: the tag in the file name was checked by valid_tag.
    let script = format!(
        "cd {STAGE} || exit 1
sha256sum -c SHA256SUMS >/dev/null 2>&1 || {{ echo 'архив не совпал с SHA256SUMS'; exit 1; }}
list=$(gzip -dc {package} | tar -t) || {{ echo 'архив не читается'; exit 1; }}
if echo \"$list\" | grep -qvE '^soundiya-tg/([A-Za-z0-9_][A-Za-z0-9._-]*)?$'; then echo 'в архиве лишние пути'; exit 1; fi
gzip -dc {package} | tar -x || {{ echo 'архив не распаковался'; exit 1; }}
cd soundiya-tg || exit 1
sha256sum -c SHA256SUMS >/dev/null 2>&1 || {{ echo 'файлы не совпали с SHA256SUMS'; exit 1; }}
for f in {files}; do [ -f \"$f\" ] || {{ echo \"в пакете нет $f\"; exit 1; }}; done
chmod 755 soundiya-tg
./soundiya-tg version"
    );
    let output = updates::run(&script, Duration::from_secs(120))
        .await
        .map_err(|e| format!("проверка не прошла: {}", e.trim()))?;
    let expected = format!("soundiya-tg {to}");
    if output.lines().last().map(str::trim) != Some(expected.as_str()) {
        return Err(format!(
            "в пакете не та версия или она здесь не запускается: {}",
            output.trim()
        ));
    }
    Ok(())
}

/// The release's SHA256SUMS: one line, a SHA-256 and the package's name.
fn check_sums(text: &str, package: &str) -> Result<(), String> {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let ok = match (lines.next(), lines.next()) {
        (Some(line), None) => matches!(
            line.split_once("  "),
            Some((hash, name)) if hash.len() == 64
                && hash.bytes().all(|b| b.is_ascii_hexdigit())
                && name == package
        ),
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        Err("SHA256SUMS релиза не про этот архив".into())
    }
}

/// Copies the installed files into `prev/`, for the watchdog to put back.
fn backup(dir: &Path) -> Result<(), String> {
    let prev = dir.join("prev");
    let _ = fs::remove_dir_all(&prev);
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&prev)
        .map_err(|e| format!("{}: {e}", prev.display()))?;
    for name in FILES {
        if let Err(e) = fs::copy(dir.join(name), prev.join(name)) {
            return Err(format!(
                "не сохранить прежнюю версию ({name}: {e}); хватает ли места в {}?",
                dir.display()
            ));
        }
    }
    Ok(())
}

fn write_private(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .and_then(|()| fs::rename(&tmp, path))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Starts the watchdog in a session of its own: install.sh stops this bot, not it.
fn spawn_watchdog(config: &Config, to: &str) -> Result<(), String> {
    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(LOG)
        .map_err(|e| format!("{LOG}: {e}"))?;
    let errors = log.try_clone().map_err(|e| format!("{LOG}: {e}"))?;
    let mut child = tokio::process::Command::new("setsid")
        .arg("sh")
        .arg("-c")
        .arg(watchdog(&config.install_dir, config.update_wait, to))
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(errors)
        .spawn()
        .map_err(|e| format!("setsid: {e}"))?;
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    Ok(())
}

/// The watchdog: the new install.sh, then up to `wait` seconds for the new bot's word; without
/// it, why, and the saved files back with their own install.sh. `dir` is a checked path and
/// `to` a checked version: neither needs quoting.
fn watchdog(dir: &str, wait: u64, to: &str) -> String {
    format!(
        "DIR={dir}
say() {{ echo \"$(date '+%F %T') self-update: $*\"; }}
sleep 3
say 'installing {to}'
ok=
if sh {STAGE}/soundiya-tg/install.sh; then
    n=0
    while [ ! -f \"$DIR/{OK}\" ] && [ \"$n\" -lt {wait} ]; do sleep 1; n=$((n + 1)); done
    [ -f \"$DIR/{OK}\" ] && ok=1
    why='новая версия не отозвалась за {wait} с'
else
    why='install.sh новой версии не сработал'
fi
if [ -n \"$ok\" ]; then
    say '{to} is running'
    rm -rf \"$DIR/prev\" \"$DIR/{OK}\"
else
    say \"rolling back: $why\"
    echo \"$why\" > \"$DIR/{FAILED}\"
    sh \"$DIR/prev/install.sh\"
    rm -rf \"$DIR/prev\"
fi
rm -rf {STAGE}
"
    )
}

/// Every bot calls this once it reached Telegram. The new version tells the watchdog it runs;
/// the previous one, put back, learns why. An update still under way is left alone.
pub fn on_start(dir: &str) -> Option<Outcome> {
    let dir = Path::new(dir);
    let note_path = dir.join(NOTE);
    let text = fs::read_to_string(&note_path).ok()?;
    let Ok(note) = serde_json::from_str::<Note>(&text) else {
        eprintln!(
            "self-update: {} is unreadable, removed",
            note_path.display()
        );
        let _ = fs::remove_file(&note_path);
        return None;
    };
    if let Ok(why) = fs::read_to_string(dir.join(FAILED)) {
        let _ = fs::remove_file(&note_path);
        let _ = fs::remove_file(dir.join(FAILED));
        return Some(Outcome::RolledBack(note, why.trim().to_owned()));
    }
    if note.to == VERSION {
        if let Err(e) = write_private(&dir.join(OK), "ok\n") {
            eprintln!("self-update: {e}");
        }
        let _ = fs::remove_file(&note_path);
        return Some(Outcome::Updated(note));
    }
    let stale = fs::metadata(&note_path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age > STALE);
    if stale {
        eprintln!(
            "self-update: {} → {} never finished, forgotten",
            note.from, note.to
        );
        let _ = fs::remove_file(&note_path);
    }
    None
}

/// The last lines of the watchdog's log, for the report after a rollback.
pub fn log_tail(lines: usize) -> String {
    let text = fs::read_to_string(LOG).unwrap_or_default();
    let tail: Vec<&str> = text.lines().rev().take(lines).collect();
    tail.into_iter().rev().collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_releases() {
        assert!(newer("v0.1.20", "0.1.19"));
        assert!(newer("0.2.0", "0.1.99"));
        assert!(newer("1.0.0", "0.9.9"));
        assert!(!newer("v0.1.19", "0.1.19"));
        assert!(!newer("v0.1.18", "0.1.19"));
        assert!(newer("v0.1.20", "0.1.20-test.3"));
        assert!(!newer("v0.1.20-test.3", "0.1.20"));
        assert!(!newer("v0.1.20-test.4", "0.1.20-test.3"));
        for bad in ["", "v", "0.1", "0.1.2.3", "0.1.x", "0.1.2-", "../0.1.2"] {
            assert!(parse(bad).is_none(), "{bad}");
            assert!(!newer(bad, "0.0.1"), "{bad}");
        }
        assert!(parse(VERSION).is_some(), "this build's version");
    }

    #[test]
    fn the_release_sums_name_only_the_package() {
        let package = package("v0.1.20");
        assert_eq!(package, "soundiya-tg-armv7-v0.1.20.tar.gz");
        let hash = "7e1edab3c6f82330a2516c505b7838286c97cd80e40fd34f3982f2947fdcd73a";
        assert!(check_sums(&format!("{hash}  {package}\n"), &package).is_ok());
        assert!(check_sums(&format!("{hash}  other.tar.gz\n"), &package).is_err());
        assert!(check_sums(&format!("{hash}  {package}\n{hash}  x\n"), &package).is_err());
        assert!(check_sums(&format!("{}  {package}\n", &hash[1..]), &package).is_err());
        assert!(check_sums("", &package).is_err());
    }

    #[test]
    fn the_watchdog_waits_and_puts_back() {
        let script = watchdog("/data/opt/soundiya-tg", 120, "0.1.20");
        assert!(script.contains("sh /tmp/soundiya-tg-self/soundiya-tg/install.sh"));
        assert!(script.contains("-lt 120"));
        assert!(script.contains("sh \"$DIR/prev/install.sh\""));
        assert!(script.starts_with("DIR=/data/opt/soundiya-tg\n"));
    }

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("soundiya-tg-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn note(to: &str) -> Note {
        Note {
            from: "0.1.0".into(),
            to: to.into(),
            chat: 42,
            message: 7,
        }
    }

    #[test]
    fn the_new_version_reports_it_runs() {
        let dir = folder("updated");
        let path = dir.to_str().unwrap();
        assert_eq!(on_start(path), None, "no note: nothing to do");
        write_private(
            &dir.join(NOTE),
            &serde_json::to_string(&note(VERSION)).unwrap(),
        )
        .unwrap();
        assert_eq!(on_start(path), Some(Outcome::Updated(note(VERSION))));
        assert!(dir.join(OK).exists(), "the watchdog is told");
        assert!(!dir.join(NOTE).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_previous_version_learns_why() {
        let dir = folder("rolled");
        let path = dir.to_str().unwrap();
        write_private(
            &dir.join(NOTE),
            &serde_json::to_string(&note("9.9.9")).unwrap(),
        )
        .unwrap();
        assert_eq!(on_start(path), None, "an update under way is left alone");
        assert!(dir.join(NOTE).exists() && !dir.join(OK).exists());
        fs::write(dir.join(FAILED), "новая версия не отозвалась за 120 с\n").unwrap();
        assert_eq!(
            on_start(path),
            Some(Outcome::RolledBack(
                note("9.9.9"),
                "новая версия не отозвалась за 120 с".into()
            ))
        );
        assert!(!dir.join(NOTE).exists() && !dir.join(FAILED).exists());
        fs::write(dir.join(NOTE), "{not json").unwrap();
        assert_eq!(on_start(path), None);
        assert!(!dir.join(NOTE).exists(), "an unreadable note is removed");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_installed_binary_updates_itself() {
        assert!(!installed("/nonexistent"));
        let exe = std::env::current_exe().unwrap();
        assert!(
            installed(exe.parent().unwrap().to_str().unwrap())
                == (exe.file_name().unwrap() == "soundiya-tg")
        );
    }
}
