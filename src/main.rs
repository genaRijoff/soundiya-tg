//! soundiya-tg: a Telegram remote for soundiya, running on the speaker next to it.
//! It only connects out (long polling), so nothing listens on the network.

// What the bot prints is its log: while it runs, each line starts with the time (`logs`).
// Defined before the modules, these take the place of std's macros in all of them.
macro_rules! eprintln {
    ($($arg:tt)*) => {
        $crate::logs::err(format_args!($($arg)*))
    };
}
macro_rules! println {
    ($($arg:tt)*) => {
        $crate::logs::out(format_args!($($arg)*))
    };
}

mod access;
mod admin;
mod ask;
mod bot;
mod config;
mod logs;
mod panel;
mod selfupdate;
mod soundiya;
mod speaker;
mod telegram;
mod updates;
mod view;
mod voice;

use std::{path::PathBuf, process::ExitCode, sync::Arc};

const USAGE: &str = "\
soundiya-tg — Telegram remote for soundiya

  soundiya-tg run      start the bot (the init script does this)
  soundiya-tg check    test the token and the connection to soundiya
  soundiya-tg version
  soundiya-tg gemini add          add a Gemini API key (pasted, checked with Google first)
  soundiya-tg gemini list         the keys (masked) and their limits
  soundiya-tg gemini remove N     remove key N
  soundiya-tg gemini test         check every key with Google

Options: --config PATH (default /data/opt/soundiya-tg/config.json)
         --socket PATH (default /run/soundiya.control)";

/// This build's version: Cargo.toml's, or the one the release workflow gives a test build
/// ("0.1.20-test.3"), so that the release 0.1.20 is offered to it as an update.
pub const VERSION: &str = match option_env!("SOUNDIYA_TG_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

/// Exit code for a setup error (config, token): run.sh waits longer before the next try,
/// so a wrong token does not hammer Telegram every few seconds.
const EXIT_SETUP: u8 = 3;

fn main() -> ExitCode {
    let mut config_path = PathBuf::from(config::DEFAULT_PATH);
    let mut socket = PathBuf::from(soundiya::DEFAULT_SOCKET);
    let mut command = None;
    let mut rest: Vec<String> = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => match args.next() {
                Some(path) => config_path = path.into(),
                None => return fail("missing --config path"),
            },
            "--socket" => match args.next() {
                Some(path) => socket = path.into(),
                None => return fail("missing --socket path"),
            },
            other if command.is_none() => command = Some(other.to_owned()),
            other if command.as_deref() == Some("gemini") => rest.push(other.to_owned()),
            other => return fail(&format!("unexpected argument '{other}'\n\n{USAGE}")),
        }
    }
    match command.as_deref() {
        Some("run") => run(config_path, socket),
        Some("check") => check(config_path, socket),
        Some("gemini") => gemini(config_path, &rest),
        Some("version" | "--version") => {
            println!("soundiya-tg {VERSION}");
            ExitCode::SUCCESS
        }
        None | Some("help" | "--help" | "-h") => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some(other) => fail(&format!("unknown command '{other}'\n\n{USAGE}")),
    }
}

fn fail(message: &str) -> ExitCode {
    eprintln!("soundiya-tg: {message}");
    ExitCode::FAILURE
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())
}

fn check(config_path: PathBuf, socket: PathBuf) -> ExitCode {
    let result = config::Config::load(&config_path).and_then(|config| {
        println!("config: ok, {} allowed user(s)", config.users.len());
        let api = telegram::Api::new(&config.api, &config.token)?;
        runtime()?.block_on(bot::check(&api, &socket))
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(&e),
    }
}

/// Where the Gemini keys and their limits live: next to config.json.
fn gemini_paths(config_path: &std::path::Path) -> (PathBuf, PathBuf) {
    (
        config_path.with_file_name("gemini-keys.json"),
        config_path.with_file_name("gemini-limits.json"),
    )
}

fn asker(
    config: &config::Config,
    config_path: &std::path::Path,
    socket: PathBuf,
) -> Result<ask::Asker, String> {
    let (keys, limits) = gemini_paths(config_path);
    let names = |list: &Option<Vec<String>>, default: &[&str]| {
        list.clone()
            .unwrap_or_else(|| default.iter().map(|m| (*m).to_owned()).collect())
    };
    ask::Asker::new(
        ask::Endpoints {
            api: config.gemini_api.clone(),
            live: config.gemini_live.clone(),
            live_models: names(&config.gemini_live_models, ask::LIVE_MODELS),
            text_models: names(&config.gemini_text_models, ask::TEXT_MODELS),
        },
        socket,
        keys,
        limits,
    )
}

/// `soundiya-tg gemini …`: keys are added here, over SSH, never through a chat.
fn gemini(config_path: PathBuf, args: &[String]) -> ExitCode {
    let result = config::Config::load(&config_path).and_then(|config| {
        let asker = asker(
            &config,
            &config_path,
            PathBuf::from(soundiya::DEFAULT_SOCKET),
        )?;
        let path = asker.keys_path().to_owned();
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        match words.as_slice() {
            ["add"] => {
                use std::io::{BufRead, IsTerminal};
                if std::io::stdin().is_terminal() {
                    eprintln!("Вставьте ключ Gemini API и нажмите Enter:");
                }
                let mut line = String::new();
                std::io::stdin()
                    .lock()
                    .read_line(&mut line)
                    .map_err(|e| e.to_string())?;
                let key = line.trim();
                if !ask::keys::valid_key(key) {
                    return Err(
                        "это не похоже на ключ Gemini API (AIza… из Google AI Studio)".into(),
                    );
                }
                match runtime()?.block_on(asker.check(key)) {
                    Ok(()) => println!("Google принял ключ {}", ask::keys::mask(key)),
                    Err(ask::gemini::Failure::Passing(detail)) => {
                        println!("Не удалось проверить ключ ({detail}); сохраняю как есть.")
                    }
                    Err(failure) => {
                        return Err(format!("Google не принял ключ: {}", failure.detail()));
                    }
                }
                match ask::keys::add(&path, key)? {
                    ask::keys::Added::New(n) => {
                        println!("Ключ №{n} сохранён. Бот возьмёт его сам, перезапуск не нужен.")
                    }
                    ask::keys::Added::Already(n) => println!("Этот ключ уже есть: №{n}."),
                }
                Ok(())
            }
            ["list"] => {
                let (keys, error) = asker.pool.status();
                if let Some(error) = error {
                    println!("⚠️ {error}");
                }
                if keys.is_empty() {
                    println!("Ключей нет: soundiya-tg gemini add");
                }
                let offset = ask::clock::local_offset();
                for (i, key) in keys.iter().enumerate() {
                    let state = match key.paused {
                        Some((limit, until)) if until == u64::MAX => limit.text().to_owned(),
                        Some((limit, until)) => format!(
                            "{} до {}",
                            limit.text(),
                            ask::clock::local_clock(until, offset)
                        ),
                        None if key.models.is_empty() => "работает".to_owned(),
                        None => key
                            .models
                            .iter()
                            .map(|(m, l, u)| {
                                format!(
                                    "{m}: {} до {}",
                                    l.text(),
                                    ask::clock::local_clock(*u, offset)
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(", "),
                    };
                    println!("{}. {}  {state}", i + 1, key.mask);
                }
                Ok(())
            }
            ["remove", number] => {
                let number: usize = number
                    .parse()
                    .map_err(|_| "remove takes a key number: remove 2".to_owned())?;
                let mask = ask::keys::remove(&path, number)?;
                println!("Ключ {mask} удалён.");
                Ok(())
            }
            ["test"] => {
                let keys = ask::keys::load(&path)?;
                if keys.is_empty() {
                    println!("Ключей нет: soundiya-tg gemini add");
                }
                let runtime = runtime()?;
                for (i, key) in keys.iter().enumerate() {
                    let verdict = match runtime.block_on(asker.check(key)) {
                        Ok(()) => "Google принимает".to_owned(),
                        Err(failure) => format!("не работает: {}", failure.detail()),
                    };
                    println!("{}. {}  {verdict}", i + 1, ask::keys::mask(key));
                }
                Ok(())
            }
            _ => Err(format!("usage:\n\n{USAGE}")),
        }
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(&e),
    }
}

fn run(config_path: PathBuf, socket: PathBuf) -> ExitCode {
    let runtime = match runtime() {
        Ok(runtime) => runtime,
        Err(e) => return fail(&e),
    };
    logs::stamp_lines();
    let result = runtime.block_on(async {
        let config = config::Config::load(&config_path)?;
        let api = telegram::Api::new(&config.api, &config.token)?;
        let me = bot::wait_for_telegram(&api).await?;
        eprintln!(
            "bot: {VERSION}, running as @{}",
            me.username.unwrap_or_default()
        );
        // Reaching Telegram is the new version's word to the watchdog of a self-update.
        let self_update = selfupdate::on_start(&config.install_dir);
        if let Err(e) = api.set_commands(view::COMMANDS).await {
            eprintln!("telegram: command menu: {e}");
        }
        let seen = config_path.with_file_name("updates.json");
        let access = config_path.with_file_name("access.json");
        voice::reset_dir();
        let panel = panel::Panel::new(
            panel::auth::Auth::load(&config_path.with_file_name("panel.json")),
            config.panel_port,
        );
        let asker = Arc::new(asker(&config, &config_path, socket.clone())?);
        let bot = Arc::new(bot::Bot::new(
            api, config, socket, seen, access, panel, asker,
        ));
        if let Some(outcome) = self_update {
            tokio::spawn(bot.clone().report_self_update(outcome));
        }
        tokio::spawn(bot.clone().watch());
        tokio::spawn(bot.clone().watch_updates());
        tokio::spawn(bot.clone().watch_speaker());
        tokio::spawn(bot.clone().watch_questions());
        tokio::spawn(panel::serve(bot.clone()));
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .map_err(|e| e.to_string())?;
        let result = tokio::select! {
            result = bot.clone().poll() => result,
            _ = terminate.recv() => Ok(()),
            _ = tokio::signal::ctrl_c() => Ok(()),
        };
        bot.stop_questions().await;
        result
    });
    match result {
        Ok(()) => {
            eprintln!("bot: stopped");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("soundiya-tg: {e}");
            ExitCode::from(EXIT_SETUP)
        }
    }
}
