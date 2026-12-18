//! `config.json`: the bot token and who may use the bot.
use serde::Deserialize;
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

pub const DEFAULT_PATH: &str = "/data/opt/soundiya-tg/config.json";
const DEFAULT_API: &str = "https://api.telegram.org";

/// Who may send voice messages to the speaker.
#[derive(Clone, Copy, Debug, Default, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum VoiceFrom {
    #[default]
    Owners,
    /// Owners and approved listeners; owners see who sent one.
    All,
    Off,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// From @BotFather.
    pub token: String,
    /// Telegram user ids allowed to use the bot (from @userinfobot); everyone else is ignored.
    pub users: Vec<i64>,
    /// A new track posts a new card with a notification sound; `false` posts it silently.
    #[serde(default = "yes")]
    pub notify: bool,
    /// The Bot API server; only tests and self-hosted Bot API servers change it.
    #[serde(default = "default_api")]
    pub api: String,
    /// Check GitHub for new soundiya releases and for news on `watch_issue`.
    #[serde(default = "yes")]
    pub updates: bool,
    /// Where soundiya releases come from, `owner/name`: the fork that builds every upstream
    /// release with `STATE`, so updates keep the bot working.
    #[serde(default = "default_repo")]
    pub github_repo: String,
    /// The repository of `watch_issue`, `owner/name`.
    #[serde(default = "default_issue_repo")]
    pub issue_repo: String,
    /// An issue in `issue_repo` to report news about (an answer, closed); 0, the default, turns it off.
    #[serde(default = "default_issue")]
    pub watch_issue: u64,
    /// GitHub endpoints and the station's autoupdater script; only tests change them.
    #[serde(default = "default_github_api")]
    pub github_api: String,
    #[serde(default = "default_github_raw")]
    pub github_raw: String,
    #[serde(default = "default_github_download")]
    pub github_download: String,
    #[serde(default = "default_autoupdate")]
    pub autoupdate: String,
    /// The installed soundiya, asked which release it is (`soundiya version`).
    #[serde(default = "default_soundiya_bin")]
    pub soundiya_bin: String,
    /// Where the bot's own releases come from, `owner/name` (the release workflow of this repo).
    #[serde(default = "default_bot_repo")]
    pub bot_repo: String,
    /// Where install.sh puts the bot, and how long a new version has to come up before it is
    /// rolled back, in seconds; only tests change them.
    #[serde(default = "default_install_dir")]
    pub install_dir: String,
    #[serde(default = "default_update_wait")]
    pub update_wait: u64,
    /// Voice messages to the speaker: `owners` (default), `all` or `off`.
    #[serde(default)]
    pub voice: VoiceFrom,
    /// The program that decodes them (Alice's `maind --gst-launch`); only tests change it.
    #[serde(default = "default_gst")]
    pub gst: String,
    /// The web panel's port in the home network (it is turned on in `/admin`).
    #[serde(default = "default_panel_port")]
    pub panel_port: u16,
    /// The Gemini API and its Live API ("Алиса, узнай …"); only tests change them.
    #[serde(default = "default_gemini_api")]
    pub gemini_api: String,
    #[serde(default = "default_gemini_live")]
    pub gemini_live: String,
    /// Live models for answers in a Gemini voice, tried in this order; `ask::LIVE_MODELS` if
    /// unset (a model Google retires can be replaced here without a new build).
    #[serde(default)]
    pub gemini_live_models: Option<Vec<String>>,
    /// Text models for answers in Alice's voice; `ask::TEXT_MODELS` if unset.
    #[serde(default)]
    pub gemini_text_models: Option<Vec<String>>,
    /// The bot's and soundiya's logs, as their run.sh write them, for the panel's «Логи»; only
    /// tests change them.
    #[serde(default = "default_bot_log")]
    pub bot_log: String,
    #[serde(default = "default_soundiya_log")]
    pub soundiya_log: String,
}

fn default_bot_log() -> String {
    "/tmp/soundiya-tg.log".to_owned()
}
fn default_soundiya_log() -> String {
    "/tmp/soundiya.log".to_owned()
}

fn default_panel_port() -> u16 {
    8765
}
fn default_gemini_api() -> String {
    crate::ask::gemini::DEFAULT_API.to_owned()
}
fn default_gemini_live() -> String {
    crate::ask::gemini::DEFAULT_LIVE.to_owned()
}
/// A Gemini model name such as `gemini-4-live`.
fn valid_model(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'))
}

fn yes() -> bool {
    true
}
fn default_api() -> String {
    DEFAULT_API.to_owned()
}
fn default_repo() -> String {
    "genaRijoff/soundiya".to_owned()
}
fn default_issue_repo() -> String {
    "ShadowBlade83/soundiya".to_owned()
}
fn default_issue() -> u64 {
    0
}
fn default_github_api() -> String {
    "https://api.github.com".to_owned()
}
fn default_github_raw() -> String {
    "https://raw.githubusercontent.com".to_owned()
}
fn default_github_download() -> String {
    "https://github.com".to_owned()
}
fn default_autoupdate() -> String {
    crate::updates::AUTOUPDATE.to_owned()
}
fn default_soundiya_bin() -> String {
    crate::updates::SOUNDIYA_BIN.to_owned()
}
fn default_bot_repo() -> String {
    "genaRijoff/soundiya-tg".to_owned()
}
fn default_install_dir() -> String {
    crate::selfupdate::INSTALL_DIR.to_owned()
}
fn default_update_wait() -> u64 {
    120
}
fn default_gst() -> String {
    crate::voice::DEFAULT_GST.to_owned()
}
fn secure_url(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://127.0.0.1")
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, String> {
        let meta = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        // The file holds the bot token: whoever reads it controls the bot.
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(format!(
                "{} is readable by others; run: chmod 600 {0}",
                path.display()
            ));
        }
        let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let config: Config =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<(), String> {
        if !valid_token(&self.token) {
            return Err(
                "token does not look like a bot token from @BotFather (123456:ABC...)".into(),
            );
        }
        if self.users.is_empty() || self.users.iter().any(|&id| id <= 0) {
            return Err("users must list your numeric Telegram id (from @userinfobot)".into());
        }
        if ![
            &self.api,
            &self.github_api,
            &self.github_raw,
            &self.github_download,
        ]
        .iter()
        .all(|url| secure_url(url))
        {
            return Err("api and the github_* endpoints must be https:// URLs".into());
        }
        if !secure_url(&self.gemini_api)
            || !(self.gemini_live.starts_with("wss://")
                || self.gemini_live.starts_with("ws://127.0.0.1"))
        {
            return Err("gemini_api must be an https:// URL and gemini_live a wss:// one".into());
        }
        for list in [&self.gemini_live_models, &self.gemini_text_models]
            .into_iter()
            .flatten()
        {
            if list.is_empty() || list.len() > 6 || !list.iter().all(|m| valid_model(m)) {
                return Err("gemini_*_models list 1 to 6 model names such as gemini-4-live".into());
            }
        }
        // These paths go into shell commands.
        let path_ok = |p: &str| {
            p.starts_with('/')
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-'))
        };
        if ![
            &self.autoupdate,
            &self.gst,
            &self.install_dir,
            &self.soundiya_bin,
        ]
        .iter()
        .all(|p| path_ok(p))
        {
            return Err(
                "autoupdate, gst, install_dir and soundiya_bin must be absolute paths of [A-Za-z0-9/._-]"
                    .into(),
            );
        }
        if !(5..=600).contains(&self.update_wait) {
            return Err("update_wait is 5 to 600 seconds".into());
        }
        let name = |part: &str| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        };
        let repo = |text: &str| matches!(text.split_once('/'), Some((o, r)) if name(o) && name(r));
        if !repo(&self.github_repo) || !repo(&self.issue_repo) || !repo(&self.bot_repo) {
            return Err("github_repo, issue_repo and bot_repo must look like owner/name".into());
        }
        Ok(())
    }

    pub fn allowed(&self, user: i64) -> bool {
        self.users.contains(&user)
    }
}

fn valid_token(token: &str) -> bool {
    let Some((id, secret)) = token.split_once(':') else {
        return false;
    };
    !id.is_empty()
        && id.bytes().all(|b| b.is_ascii_digit())
        && secret.len() >= 30
        && secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const TOKEN: &str = "123456:AAbbCCddEEffGGhhIIjjKKllMMnnOOpp_-";

    fn write(mode: u32, text: &str) -> tempfile::Path {
        tempfile::write(mode, text)
    }

    #[test]
    fn accepts_a_private_valid_config() {
        let file = write(0o600, &format!(r#"{{"token":"{TOKEN}","users":[42]}}"#));
        let config = Config::load(file.path()).unwrap();
        assert!(config.allowed(42));
        assert!(!config.allowed(43));
        assert!(config.notify);
        assert_eq!(config.api, "https://api.telegram.org");
        assert!(config.updates);
        assert_eq!(config.github_repo, "genaRijoff/soundiya");
        assert_eq!(config.issue_repo, "ShadowBlade83/soundiya");
        assert_eq!(config.watch_issue, 0);
        assert_eq!(config.autoupdate, crate::updates::AUTOUPDATE);
        assert_eq!(config.bot_repo, "genaRijoff/soundiya-tg");
        assert_eq!(config.soundiya_bin, "/data/opt/soundiya/soundiya");
        assert_eq!(config.install_dir, "/data/opt/soundiya-tg");
        assert_eq!(config.update_wait, 120);
        assert_eq!(config.voice, VoiceFrom::Owners);
        assert_eq!(config.gst, "/system/vendor/quasar/maind");
        assert_eq!(
            config.gemini_api,
            "https://generativelanguage.googleapis.com"
        );
        assert_eq!(
            config.gemini_live,
            "wss://generativelanguage.googleapis.com"
        );
        assert_eq!(config.gemini_live_models, None);
        let file = write(
            0o600,
            &format!(
                r#"{{"token":"{TOKEN}","users":[42],"gemini_live_models":["gemini-5-live"],"gemini_api":"http://127.0.0.1:9","gemini_live":"ws://127.0.0.1:9"}}"#
            ),
        );
        let config = Config::load(file.path()).unwrap();
        assert_eq!(
            config.gemini_live_models,
            Some(vec!["gemini-5-live".to_owned()])
        );
    }

    #[test]
    fn refuses_a_config_others_can_read() {
        let file = write(0o644, &format!(r#"{{"token":"{TOKEN}","users":[42]}}"#));
        assert!(
            Config::load(file.path())
                .err()
                .unwrap()
                .contains("chmod 600")
        );
    }

    #[test]
    fn refuses_bad_values() {
        for text in [
            r#"{"token":"nope","users":[42]}"#.to_owned(),
            format!(r#"{{"token":"{TOKEN}","users":[]}}"#),
            format!(r#"{{"token":"{TOKEN}","users":[-5]}}"#),
            format!(r#"{{"token":"{TOKEN}","users":[42],"api":"http://evil"}}"#),
            format!(r#"{{"token":"{TOKEN}","users":[42],"typo":1}}"#),
            format!(r#"{{"token":"{TOKEN}","users":[42],"github_repo":"a/b/../c"}}"#),
            format!(r#"{{"token":"{TOKEN}","users":[42],"github_api":"http://evil"}}"#),
            format!(r#"{{"token":"{TOKEN}","users":[42],"github_download":"http://evil"}}"#),
            format!(r#"{{"token":"{TOKEN}","users":[42],"issue_repo":"a"}}"#),
            format!(r#"{{"token":"{TOKEN}","users":[42],"autoupdate":"/x; reboot"}}"#),
            format!(r#"{{"token":"{TOKEN}","users":[42],"autoupdate":"relative.sh"}}"#),
            format!(r#"{{"token":"{TOKEN}","users":[42],"gst":"/x y"}}"#),
            format!(r#"{{"token":"{TOKEN}","users":[42],"install_dir":"/x;rm"}}"#),
            format!(r#"{{"token":"{TOKEN}","users":[42],"bot_repo":"x"}}"#),
            format!(r#"{{"token":"{TOKEN}","users":[42],"soundiya_bin":"soundiya"}}"#),
            format!(r#"{{"token":"{TOKEN}","users":[42],"update_wait":1}}"#),
            format!(r#"{{"token":"{TOKEN}","users":[42],"voice":"everyone"}}"#),
            format!(r#"{{"token":"{TOKEN}","users":[42],"gemini_api":"http://evil"}}"#),
            format!(r#"{{"token":"{TOKEN}","users":[42],"gemini_live":"ws://evil"}}"#),
            format!(r#"{{"token":"{TOKEN}","users":[42],"gemini_live_models":[]}}"#),
            format!(r#"{{"token":"{TOKEN}","users":[42],"gemini_text_models":["models/x y"]}}"#),
        ] {
            let file = write(0o600, &text);
            assert!(Config::load(file.path()).is_err(), "{text}");
        }
    }

    /// A tiny temporary file helper, to avoid a dependency for three tests.
    mod tempfile {
        use super::*;
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        pub struct Path(std::path::PathBuf);
        impl Path {
            pub fn path(&self) -> &std::path::Path {
                &self.0
            }
        }
        impl Drop for Path {
            fn drop(&mut self) {
                let _ = fs::remove_file(&self.0);
            }
        }
        pub fn write(mode: u32, text: &str) -> Path {
            let n = N.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("soundiya-tg-{}-{n}.json", std::process::id()));
            let mut file = fs::File::create(&path).unwrap();
            file.write_all(text.as_bytes()).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            Path(path)
        }
    }
}
