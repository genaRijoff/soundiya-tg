//! Telegram updates in, soundiya commands out; a watcher keeps the player cards current.
use crate::{
    VERSION,
    access::{self, Access, Role},
    admin,
    config::{Config, VoiceFrom},
    selfupdate,
    soundiya::{self, State},
    speaker,
    telegram::{Api, CallbackQuery, Error, Message, Update, User},
    updates::{self, BotRelease, GitHub, Release, Seen},
    view, voice,
};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{sync::Notify, time::Instant};

/// How often the watcher reads soundiya's state.
const WATCH_EVERY: Duration = Duration::from_secs(1);
/// While a track plays, its card's progress bar is redrawn this often.
const PROGRESS_EVERY: Duration = Duration::from_secs(15);
/// Longest pause between attempts to reach Telegram, so the bot is back soon after the network.
const MAX_BACKOFF: u64 = 15;
/// After a jump, the queue message is redrawn once the new track is current.
const JUMP_REDRAW_AFTER: Duration = Duration::from_millis(900);

pub struct Bot {
    api: Api,
    config: Config,
    socket: PathBuf,
    /// The live player card in each chat, which the watcher edits.
    cards: Mutex<HashMap<i64, i64>>,
    /// Chats whose card shows the sleep timer choices instead of the controls.
    sleep_menus: Mutex<HashSet<i64>>,
    /// Chats that asked for a fresh card at the bottom of the chat.
    wanted: Mutex<HashSet<i64>>,
    wake: Notify,
    github: Option<GitHub>,
    /// What was already reported about releases and the watched issue.
    seen_path: PathBuf,
    /// An install or rollback is running: a second press waits for it.
    updating: AtomicBool,
    /// A voice message is on its way to the speaker: the next one waits.
    voice_busy: AtomicBool,
    /// Owners' Telegram first names, for "передай …" (fetched by `watch_speaker`).
    owner_names: Mutex<Vec<(i64, String)>>,
    /// Listeners the owners let in, and where they are kept.
    access: Mutex<Access>,
    access_path: PathBuf,
    /// Strangers who asked for access since the start, with their names; each asks once.
    requests: Mutex<HashMap<i64, Request>>,
    last_action: Mutex<Option<Action>>,
    /// The web panel's PIN, sessions and caches (`panel`).
    panel: crate::panel::Panel,
    /// "Алиса, узнай …": Gemini, its keys, the conversation so far (`ask`).
    ask: Arc<crate::ask::Asker>,
    /// Why questions do not reach the bot (an old soundiya), for `/admin`.
    ask_problem: Mutex<Option<String>>,
    /// When each kind of "узнай" trouble was last reported to the owners.
    ask_alerts: Mutex<HashMap<&'static str, Instant>>,
    /// What an owner's next message is awaited as ("✏️ Изменить" the rules, "🔑 Добавить
    /// ключ"), in which chat, since when.
    awaited: Mutex<Option<(i64, Input, Instant)>>,
    /// The task that waits for the YouTube code to be entered, one at a time.
    youtube_watch: Mutex<Option<tokio::task::AbortHandle>>,
}

/// soundiya's answer to `QUESTIONS`.
#[derive(Default, serde::Deserialize)]
struct QuestionsReply {
    #[serde(default)]
    warm: bool,
    /// The hint is for a phrase of the conversation.
    #[serde(default)]
    warm_talk: bool,
    #[serde(default)]
    questions: Vec<String>,
    /// Phrases of the conversation with the agent.
    #[serde(default)]
    talk: Vec<TalkItem>,
}

#[derive(serde::Deserialize)]
struct TalkItem {
    kind: String,
    #[serde(default)]
    text: String,
}

/// More pending requests than this are ignored, so strangers cannot flood the owners.
const MAX_REQUESTS: usize = 50;
/// An unanswered request may be repeated after this; a refused one after `REFUSED_FOR`.
const ASK_AGAIN: Duration = Duration::from_secs(10 * 60);
const REFUSED_FOR: Duration = Duration::from_secs(60 * 60);

struct Request {
    name: String,
    at: Instant,
    refused: bool,
}
impl Request {
    fn expired(&self) -> bool {
        self.at.elapsed() >= if self.refused { REFUSED_FOR } else { ASK_AGAIN }
    }
}
/// A bot command counts as the cause of a track change this long after it was given.
const ACTION_FRESH: Duration = Duration::from_secs(30);

/// The last bot command that may change the track, and who gave it.
struct Action {
    user: i64,
    at: Instant,
    /// A search, playlist, chart or likes: a new queue that this user started.
    loads: bool,
}

/// Who gets the new-track card with a sound (`loud`) and who gets it silently (`quiet`).
/// `lead` started the queue from the bot (None: by voice); `actor` just switched the track.
/// `/notify off` drops the cards for tracks someone else started; the one who just searched
/// or switched still gets the card, silently, so the controls are at hand.
fn recipients(
    owners: &[i64],
    lead: Option<i64>,
    actor: Option<i64>,
    muted: &[i64],
) -> (Vec<i64>, Vec<i64>) {
    let mut loud: Vec<i64> = lead.map_or_else(|| owners.to_vec(), |u| vec![u]);
    if let Some(a) = actor.filter(|a| !loud.contains(a)) {
        loud.push(a);
    }
    let quiet = owners
        .iter()
        .copied()
        .filter(|o| !loud.contains(o))
        .collect();
    let audible = |list: Vec<i64>| {
        list.into_iter()
            .filter(|u| !muted.contains(u))
            .collect::<Vec<_>>()
    };
    let mut quiet = audible(quiet);
    if let Some(a) = actor.filter(|a| muted.contains(a)) {
        quiet.push(a);
    }
    (audible(loud), quiet)
}

/// Tells one queue from another: a new one means a new search, playlist or chart.
fn queue_signature(state: &Result<State, String>) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let state = state.as_ref().ok()?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for entry in &state.queue {
        entry.id.hash(&mut hasher);
    }
    Some(hasher.finish())
}

/// First update check after start, then this often.
const UPDATES_FIRST: Duration = Duration::from_secs(120);
const UPDATES_EVERY: Duration = Duration::from_secs(6 * 3600);

/// What the card shows, apart from the progress: a change means a redraw now.
fn look(state: &Result<State, String>) -> String {
    match state {
        Ok(s) => format!(
            "{}|{}|{}|{:?}|{}|{:?}",
            s.state,
            s.index,
            s.repeat,
            s.sleep,
            s.queue.len(),
            s.volume
        ),
        Err(e) => format!("error|{e}"),
    }
}

fn track(state: &Result<State, String>) -> Option<(usize, u64)> {
    state
        .as_ref()
        .ok()
        .and_then(|s| s.current().map(|t| (s.index, t.id)))
}

impl Bot {
    pub fn new(
        api: Api,
        config: Config,
        socket: PathBuf,
        seen_path: PathBuf,
        access_path: PathBuf,
        panel: crate::panel::Panel,
        ask: Arc<crate::ask::Asker>,
    ) -> Self {
        let github = config
            .updates
            .then(|| GitHub::new(&config))
            .and_then(|g| g.map_err(|e| eprintln!("updates: {e}")).ok());
        let access = Access::load(&access_path);
        crate::ask::clock::set_zone(access.tz.as_deref());
        Bot {
            access: Mutex::new(access),
            access_path,
            requests: Mutex::default(),
            last_action: Mutex::default(),
            github,
            seen_path,
            updating: AtomicBool::new(false),
            voice_busy: AtomicBool::new(false),
            owner_names: Mutex::new(Vec::new()),
            api,
            config,
            socket,
            cards: Mutex::default(),
            sleep_menus: Mutex::default(),
            wanted: Mutex::default(),
            wake: Notify::new(),
            panel,
            ask,
            ask_problem: Mutex::new(None),
            ask_alerts: Mutex::default(),
            awaited: Mutex::default(),
            youtube_watch: Mutex::default(),
        }
    }

    // ---- what the web panel uses ----

    pub fn panel(&self) -> &crate::panel::Panel {
        &self.panel
    }

    pub fn panel_on(&self) -> bool {
        self.access.lock().unwrap().panel()
    }

    pub async fn player(&self) -> Result<State, String> {
        self.state().await
    }

    /// A panel command; the cards in the chats follow the change as usual.
    pub async fn soundiya(&self, command: &str, argument: &str) -> Result<String, String> {
        let reply = self.command(command, argument).await;
        self.wake.notify_one();
        reply
    }

    pub async fn soundiya_slow(
        &self,
        command: &str,
        argument: &str,
        limit: Duration,
    ) -> Result<String, String> {
        soundiya::command_within(&self.socket, command, argument, limit).await
    }

    /// The "узнай" and conversation settings.
    pub fn gemini_settings(&self) -> crate::ask::Settings {
        self.ask_settings()
    }

    /// The chosen time zone's id; `None`: the speaker's own clock.
    pub fn time_zone(&self) -> Option<String> {
        self.access.lock().unwrap().tz.clone()
    }

    /// The owner's time zone: an id of `clock::ZONES`, or `None` for the speaker's own clock.
    /// Saved, and used at once.
    pub fn set_time_zone(&self, id: Option<&str>) -> Result<(), String> {
        if let Some(id) = id
            && crate::ask::clock::zone(id).is_none()
        {
            return Err("нет такого часового пояса".into());
        }
        self.access.lock().unwrap().tz = id.map(str::to_owned);
        crate::ask::clock::set_zone(id);
        self.save_access()
    }

    /// The names «Логи» masks besides numbers and addresses: listeners', owners' first names.
    pub fn known_names(&self) -> Vec<String> {
        let mut names: Vec<String> = (self.access.lock().unwrap().listeners.iter())
            .map(|l| l.name.clone())
            .collect();
        names.extend(
            self.owner_names
                .lock()
                .unwrap()
                .iter()
                .map(|(_, n)| n.clone()),
        );
        names
    }

    /// Where the bot's and soundiya's logs are.
    pub fn log_paths(&self) -> (&str, &str) {
        (&self.config.bot_log, &self.config.soundiya_log)
    }

    /// Sends the owners a file (the panel's report).
    pub async fn send_owners_file(
        &self,
        name: &str,
        bytes: &[u8],
        caption: &str,
    ) -> Result<(), String> {
        let mut problem = Some("в config.json нет владельцев".to_owned());
        for &owner in &self.config.users {
            match self.api.send_document(owner, name, bytes, caption).await {
                Ok(_) => problem = None,
                Err(e) => {
                    eprintln!("telegram: report: {e}");
                    problem.get_or_insert(format!("Telegram: {e}"));
                }
            }
        }
        problem.map_or(Ok(()), Err)
    }

    /// The panel's «Обновления»: the bot's and soundiya's latest releases and the installed
    /// soundiya; `None` when update checks are off (`"updates": false`).
    pub async fn releases(
        &self,
    ) -> Option<(
        Result<BotRelease, String>,
        Result<Release, String>,
        Option<updates::Installed>,
    )> {
        let github = self.github.as_ref()?;
        Some(tokio::join!(
            github.bot_latest(),
            github.latest(),
            updates::installed(&self.config.soundiya_bin)
        ))
    }

    /// Whether this bot can replace itself (it runs from where install.sh put it).
    pub fn can_update_itself(&self) -> bool {
        selfupdate::installed(&self.config.install_dir)
    }

    /// The bot's update, started in the panel: as the button in Telegram does it. The first
    /// owner gets a message about it, which the new version edits with the outcome. `Ok`: the
    /// version being installed (this bot stops in a moment).
    pub async fn update_bot_from_panel(&self, tag: &str) -> Result<String, String> {
        if self.updating.swap(true, Ordering::AcqRel) {
            return Err("уже обновляется, подожди".into());
        }
        let result = self.update_bot_for_panel(tag).await;
        if result.is_err() {
            self.updating.store(false, Ordering::Release);
        }
        result
    }

    async fn update_bot_for_panel(&self, tag: &str) -> Result<String, String> {
        let github = self
            .github
            .as_ref()
            .ok_or("проверка обновлений выключена")?;
        let owner = *self
            .config
            .users
            .first()
            .ok_or("в config.json нет владельца")?;
        let wait = format!(
            "⏳ Обновляю бота до {} из веб-панели: скачиваю, проверяю SHA-256… Бот перезапустится, музыка не прервётся.",
            view::esc(version_of(tag))
        );
        let message = match self.api.send(owner, &wait, None, true).await {
            Ok(m) => m.message_id,
            Err(e) => {
                eprintln!("telegram: update from the panel: {e}");
                0
            }
        };
        match selfupdate::start(github, &self.config, tag, owner, message).await {
            Ok(to) => {
                eprintln!("self-update: {VERSION} → {to}: handed to the watchdog (from the panel)");
                let text = format!(
                    "⏳ Ставлю {}, бот перезапускается… Напишу здесь, как только поднимется (до {}).",
                    view::esc(&to),
                    spoken_wait(self.config.update_wait)
                );
                let _ = self.api.edit(owner, message, &text, None).await;
                Ok(to)
            }
            Err(e) => {
                eprintln!("self-update: {e}");
                let text = format!("❌ Бот не обновлён: {}", view::esc(&e));
                let _ = self.api.edit(owner, message, &text, None).await;
                Err(e)
            }
        }
    }

    /// Installs soundiya's release `tag` for the panel, as the button in Telegram does (the
    /// music pauses for it): what happened, in words and the autoupdater's output.
    pub async fn install_soundiya(&self, tag: &str) -> Result<String, String> {
        if self.updating.swap(true, Ordering::AcqRel) {
            return Err("уже выполняется установка, подожди".into());
        }
        // The autoupdater waits for a pause in the music; give it one.
        let _ = self.command("PAUSE", "").await;
        let result = match &self.github {
            Some(github) => github.install(tag, &self.config.autoupdate).await,
            None => Err("проверка обновлений выключена".to_owned()),
        };
        tokio::time::sleep(Duration::from_secs(5)).await;
        let state = self.state().await;
        self.updating.store(false, Ordering::Release);
        self.wake.notify_one();
        let output = result.map_err(|e| format!("Не получилось.\n{}", e.trim()))?;
        let output = output.trim();
        Ok(match state {
            Ok(_) => format!("Готово, бот работает полностью.\n{output}"),
            Err(e) if e.contains("STATE") => format!(
                "Установлено, но в этой версии нет STATE: карточка и очередь в боте не работают. Вернуть прежнюю — /updates в Telegram.\n{output}"
            ),
            Err(e) => format!("Выполнено, но soundiya: {e}\n{output}"),
        })
    }

    /// A new PIN from the panel itself: every browser is signed out, the owners get the PIN in
    /// Telegram, as /admin shows it.
    pub async fn new_panel_pin(&self) -> Result<(), String> {
        let pin = {
            let mut auth = self.panel.auth.lock().unwrap();
            auth.new_pin()?;
            auth.pin().to_owned()
        };
        let text = format!(
            "🔑 Новый PIN веб-панели: <tg-spoiler>{}</tg-spoiler>\n\
             Сменён в самой панели, все браузеры вышли. Адрес: {}",
            view::esc(&pin),
            view::esc(&self.panel.address())
        );
        for &owner in &self.config.users {
            if let Err(e) = self.api.send(owner, &text, None, true).await {
                eprintln!("telegram: new PIN: {e}");
            }
        }
        Ok(())
    }

    /// How many Gemini keys there are and how many rest at a limit (never the keys).
    pub fn gemini_keys(&self) -> crate::panel::settings::Keys {
        let (keys, error) = self.ask.pool.status();
        crate::panel::settings::Keys {
            count: keys.len(),
            paused: keys.iter().filter(|k| k.paused.is_some()).count(),
            error,
        }
    }

    /// A change of the Gemini settings from the panel, checked as the menus check them and
    /// saved; when nothing listens any more, Alice answers again at once (as in the menus).
    pub async fn change_gemini_settings(
        &self,
        change: &crate::panel::settings::Change,
    ) -> Result<(), String> {
        let turned_off = {
            let mut access = self.access.lock().unwrap();
            let mut settings = access.ask();
            let listened = settings.listens();
            crate::panel::settings::apply(&mut settings, change)?;
            let turned_off = listened && !settings.listens();
            access.ask = Some(settings);
            turned_off
        };
        self.save_access()?;
        if turned_off {
            let _ = self.command("ASKOFF", "").await;
        }
        Ok(())
    }

    /// "Проверить голос" on the panel: a short phrase in the voice of "узнай" answers or of the
    /// agent (`agent`), on the speaker; what went wrong, in plain words.
    /// A question typed on the panel: answered aloud on the speaker, as "узнай" answers are
    /// (`speak`), or in text only. The answer's text, or why there is none.
    pub async fn panel_question(&self, question: &str, speak: bool) -> Result<String, String> {
        use crate::ask::Outcome;
        let outcome = if speak {
            let settings = self.ask_settings();
            let volume = self.access.lock().unwrap().voice_volume();
            let outcome = self.ask.answer(question, &settings, volume).await;
            if let Outcome::Text { text, .. } = &outcome
                && let Err(e) = self.command("SAY", text).await
            {
                eprintln!("panel: say: {e}");
            }
            outcome
        } else {
            self.ask.answer_text(question).await
        };
        match outcome {
            Outcome::Spoken { words, .. } if words.trim().is_empty() => {
                Ok("(ответ голосом)".into())
            }
            Outcome::Spoken { words: text, .. } | Outcome::Text { text, .. } => {
                Ok(text.trim().to_owned())
            }
            Outcome::Failed { say, why } => {
                self.ask_alert(&why).await;
                Err(say)
            }
        }
    }

    /// Checks a Gemini key with Google and saves it (`from`: where it came, for the log). Where
    /// it went and the verdict ("Google принял", or that the check could not be made); why
    /// not, when Google refused it or it is not a key.
    pub async fn add_gemini_key(
        &self,
        key: &str,
        from: &str,
    ) -> Result<(crate::ask::keys::Added, String), String> {
        use crate::ask::{gemini::Failure, keys};
        let key = key.trim();
        if !keys::valid_key(key) {
            return Err("это не похоже на ключ Gemini (AIza… из Google AI Studio)".into());
        }
        let mask = keys::mask(key);
        let verdict = match self.ask.check(key).await {
            Ok(()) => "Google принял".to_owned(),
            Err(Failure::Passing(detail)) => {
                format!("проверить у Google не удалось ({detail}), сохранил как есть")
            }
            Err(failure) => {
                return Err(format!(
                    "Google не принял ключ {mask}: {}",
                    failure.detail()
                ));
            }
        };
        let added = keys::add(self.ask.keys_path(), key)?;
        if matches!(added, keys::Added::New(_)) {
            eprintln!("ask: key {mask} added in {from}");
        }
        Ok((added, verdict))
    }

    /// Removes Gemini key number `number` (from 1); its mask.
    pub fn remove_gemini_key(&self, number: usize) -> Result<String, String> {
        let mask = crate::ask::keys::remove(self.ask.keys_path(), number)?;
        eprintln!("ask: key {mask} removed on the panel");
        Ok(mask)
    }

    /// Asks Google about every Gemini key (nothing is spent): each key's mask and verdict.
    pub async fn check_gemini_keys(&self) -> Result<Vec<(String, Result<(), String>)>, String> {
        let keys = crate::ask::keys::load(self.ask.keys_path())?;
        let mut verdicts = Vec::with_capacity(keys.len());
        for key in &keys {
            let verdict = self.ask.check(key).await.map_err(|f| f.detail().to_owned());
            verdicts.push((crate::ask::keys::mask(key), verdict));
        }
        Ok(verdicts)
    }

    /// The Gemini keys as the panel shows them: masks and pauses, never the keys.
    pub fn gemini_key_statuses(&self) -> (Vec<crate::ask::keys::KeyStatus>, Option<String>) {
        self.ask.pool.status()
    }

    /// The voice "узнай" answers in, as the owner knows it ("Подкастер", "Алиса").
    pub fn ask_voice_name(&self) -> String {
        crate::ask::voice_name(&self.ask_settings().voice)
    }

    /// The installed soundiya's release ("0.1.10-bot.9") or version.
    pub async fn soundiya_version(&self) -> Option<String> {
        let installed = updates::installed(&self.config.soundiya_bin).await?;
        Some(
            installed
                .release
                .map_or(installed.version, |r| version_of(&r).to_owned()),
        )
    }

    pub async fn voice_test(&self, agent: bool) -> Result<(), String> {
        use crate::ask::{Outcome, Why};
        let settings = self.ask_settings();
        let (voice, phrase) = if agent {
            (
                settings.agent_voice().to_owned(),
                format!("Привет! Я {}. Давай поговорим!", settings.name),
            )
        } else {
            (
                settings.voice.clone(),
                "Привет! Я на связи и готов ответить на вопрос.".to_owned(),
            )
        };
        if voice == crate::ask::ALICE {
            return self
                .command("SAY", "Привет! Я на связи и готова ответить на вопрос.")
                .await
                .map(drop)
                .map_err(|e| format!("Алиса не сказала: {e}"));
        }
        let volume = self.access.lock().unwrap().voice_volume();
        match self.ask.sample(&voice, &phrase, volume).await {
            Outcome::Failed { say, why } => Err(match why {
                Why::NoKeys => format!("{say} Ключи Gemini добавляются в Telegram: /admin → «узнай»."),
                Why::Trouble(detail) | Why::Speaker(detail) => format!("{say} ({detail})"),
                _ => say,
            }),
            _ => Ok(()),
        }
    }

    pub async fn tell_owners(&self, text: &str) {
        for &owner in &self.config.users {
            if let Err(e) = self.api.send(owner, &view::esc(text), None, false).await {
                eprintln!("telegram: {e}");
            }
        }
    }

    fn admin_home(&self, access: &Access, mode: VoiceFrom) -> (String, serde_json::Value) {
        admin::home(access, mode, self.panel_view(access))
    }

    /// The `/admin` line about the panel: its address and PIN while it is on.
    fn panel_view(&self, access: &Access) -> Option<(String, String)> {
        access.panel().then(|| {
            (
                self.panel.address(),
                self.panel.auth.lock().unwrap().pin().to_owned(),
            )
        })
    }

    async fn state(&self) -> Result<State, String> {
        soundiya::state(&self.socket).await
    }

    async fn command(&self, command: &str, argument: &str) -> Result<String, String> {
        soundiya::command(&self.socket, command, argument).await
    }

    fn want_card(&self, chat: i64) {
        self.wanted.lock().unwrap().insert(chat);
        self.wake.notify_one();
    }

    fn card_for(&self, chat: i64, state: &Result<State, String>) -> (String, serde_json::Value) {
        let (text, keyboard) = view::card(state);
        let menu = self.sleep_menus.lock().unwrap().contains(&chat);
        match state {
            Ok(s) if menu && s.current().is_some() => (text, view::sleep_keyboard(s)),
            _ => (text, keyboard),
        }
    }

    // ---- the watcher ----

    pub async fn watch(self: Arc<Self>) {
        let mut tick = tokio::time::interval(WATCH_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last_track = None;
        let mut last_look = String::new();
        let mut last_draw = Instant::now();
        // Who started the playing queue from the bot; None when it was started by voice.
        let (mut last_queue, mut lead) = (None, None);
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                () = self.wake.notified() => {}
            }
            let state = self.state().await;
            let (now_track, now_look) = (track(&state), look(&state));
            let wanted: Vec<i64> = self.wanted.lock().unwrap().drain().collect();
            if now_track.is_some() && now_track != last_track {
                // A new track: a new card, so the chat shows (and rings for) what plays now.
                let action = self
                    .last_action
                    .lock()
                    .unwrap()
                    .take()
                    .filter(|a| a.at.elapsed() < ACTION_FRESH);
                let queue = queue_signature(&state);
                if queue != last_queue {
                    lead = action.as_ref().filter(|a| a.loads).map(|a| a.user);
                    last_queue = queue;
                }
                let actor = action
                    .map(|a| a.user)
                    .filter(|&u| self.role(u) != Role::Stranger);
                let lead_user = lead.filter(|&u| self.role(u) != Role::Stranger);
                let muted = self.access.lock().unwrap().muted.clone();
                let (loud, quiet) = recipients(&self.config.users, lead_user, actor, &muted);
                for user in loud {
                    self.new_card(user, &state, !self.config.notify).await;
                }
                for user in quiet {
                    self.new_card(user, &state, true).await;
                }
                last_draw = Instant::now();
            } else {
                for chat in wanted {
                    self.new_card(chat, &state, true).await;
                }
                let playing = state.as_ref().is_ok_and(State::playing);
                if now_look != last_look || (playing && last_draw.elapsed() >= PROGRESS_EVERY) {
                    self.redraw_cards(&state).await;
                    last_draw = Instant::now();
                }
            }
            last_track = now_track;
            last_look = now_look;
        }
    }

    async fn new_card(&self, chat: i64, state: &Result<State, String>, silent: bool) {
        self.sleep_menus.lock().unwrap().remove(&chat);
        let old = self.cards.lock().unwrap().remove(&chat);
        if let Some(old) = old {
            let _ = self.api.delete(chat, old).await;
        }
        let (text, keyboard) = self.card_for(chat, state);
        match self.api.send(chat, &text, Some(keyboard), silent).await {
            Ok(message) => {
                self.cards.lock().unwrap().insert(chat, message.message_id);
            }
            // 403: the user has not pressed Start in the bot yet, or blocked it.
            Err(e) => eprintln!("telegram: card for {chat}: {e}"),
        }
    }

    async fn redraw_cards(&self, state: &Result<State, String>) {
        let cards: Vec<(i64, i64)> = self
            .cards
            .lock()
            .unwrap()
            .iter()
            .map(|(&c, &m)| (c, m))
            .collect();
        for (chat, message) in cards {
            let (text, keyboard) = self.card_for(chat, state);
            if let Err(e) = self.api.edit(chat, message, &text, Some(keyboard)).await {
                eprintln!("telegram: redraw card in {chat}: {e}");
                if e.code() == Some(400) {
                    // Deleted by the user; /now brings a new one.
                    self.cards.lock().unwrap().remove(&chat);
                }
            }
        }
    }

    // ---- updates ----

    /// Long-polls Telegram until the token turns out to be wrong.
    pub async fn poll(self: Arc<Self>) -> Result<(), String> {
        let mut offset = 0;
        let mut backoff = 1;
        loop {
            match self.api.get_updates(offset).await {
                Ok(updates) => {
                    backoff = 1;
                    for update in updates {
                        offset = update.update_id + 1;
                        self.clone().handle(update).await;
                    }
                }
                Err(e) if matches!(e.code(), Some(401 | 404)) => {
                    return Err(format!("{e} (check the token in config.json)"));
                }
                Err(e) => {
                    if e.code().is_none() {
                        // No answer at all: start over with fresh connections.
                        self.api.reset();
                    }
                    let wait = e.retry_after().unwrap_or(backoff);
                    eprintln!("telegram: {e}; retrying in {wait} s");
                    tokio::time::sleep(Duration::from_secs(wait)).await;
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                }
            }
        }
    }

    async fn handle(self: Arc<Self>, update: Update) {
        if let Some(message) = update.message {
            if message.voice.is_some() {
                return self.on_voice(message).await;
            }
            self.on_message(message).await;
        } else if let Some(query) = update.callback_query {
            self.on_callback(query).await;
        }
    }

    async fn reply(&self, chat: i64, text: &str) {
        if let Err(e) = self.api.send(chat, text, None, true).await {
            eprintln!("telegram: reply in {chat}: {e}");
        }
    }

    async fn on_message(&self, message: Message) {
        let Some(from) = message.from.as_ref() else {
            return;
        };
        let (user, chat) = (from.id, message.chat.id);
        // Private chats only: in a group anyone could press the buttons.
        if message.chat.kind != "private" {
            eprintln!(
                "bot: ignored a message from user {user} in a {} chat",
                message.chat.kind
            );
            return;
        }
        let role = self.role(user);
        if role == Role::Stranger {
            return self.stranger(from, chat).await;
        }
        let Some(text) = message
            .text
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        else {
            return;
        };
        // "✏️ Изменить" in the rules menu or "🔑 Добавить ключ": the owner's next message is the
        // agent's rules or a Gemini key; a command instead cancels that.
        let awaited = self
            .take_awaited(chat)
            .filter(|_| role == Role::Owner && !text.starts_with('/'));
        // A Gemini key never goes to a search: its message is deleted at once, and an owner's
        // key is saved, asked for or not.
        let key = key_in(text).or((awaited == Some(Input::Key)).then_some(text));
        if let Some(key) = key {
            return self.on_key(chat, message.message_id, role, key).await;
        }
        if awaited == Some(Input::Rules) {
            return self.save_rules(chat, text).await;
        }
        let Some(command) = text.strip_prefix('/') else {
            // "ютуб Сплин" is a YouTube search, "ютуб" alone the liked videos.
            if let Some(query) = youtube_query(text) {
                let command = if query.is_empty() {
                    "YTLIKES"
                } else {
                    "YTPLAY"
                };
                return self.play(chat, command, query).await;
            }
            // Plain text is a search or a soundcloud.com link.
            return self.play(chat, "PLAY", text).await;
        };
        let (name, argument) = command
            .split_once(char::is_whitespace)
            .unwrap_or((command, ""));
        let name = name.split('@').next().unwrap_or("").to_ascii_lowercase();
        let argument = argument.trim();
        let control = |command: &'static str| (command, true);
        let (command, card) = match name.as_str() {
            "start" | "help" => {
                let owner = if role == Role::Owner {
                    view::OWNER_HELP
                } else {
                    ""
                };
                self.reply(chat, &format!("{}{owner}", view::HELP)).await;
                return self.want_card(chat);
            }
            "updates" | "users" | "allow" | "deny" if role != Role::Owner => {
                return self.reply(chat, "Это может только владелец колонки.").await;
            }
            "users" => return self.send_users(chat).await,
            "notify" => return self.notify_command(chat, argument).await,
            "voice" | "voicevol" | "admin" | "askskip" | "askname" if role != Role::Owner => {
                return self.reply(chat, "Это может только владелец колонки.").await;
            }
            "askskip" => return self.askskip_command(chat, argument).await,
            "askname" => return self.askname_command(chat, argument).await,
            "voicevol" => return self.voicevol_command(chat, argument).await,
            "voice" => return self.voice_command(chat, argument).await,
            "admin" => return self.send_admin(chat).await,
            "allow" => return self.allow_command(chat, argument).await,
            "deny" => return self.deny_command(chat, argument).await,
            "now" => return self.want_card(chat),
            "queue" => return self.send_queue(chat).await,
            "updates" => return self.updates_status(chat).await,
            "play" if argument.is_empty() => {
                return self.reply(chat, "Напиши: /play исполнитель или трек").await;
            }
            "play" => return self.play(chat, "PLAY", argument).await,
            "playlist" if argument.is_empty() => {
                return self.reply(chat, "Напиши: /playlist название").await;
            }
            "playlist" => return self.play(chat, "PLAYLIST", argument).await,
            "fav" => return self.play(chat, "FAV", "").await,
            "top" => return self.play(chat, "TOP", argument).await,
            "trending" => return self.play(chat, "TRENDING", argument).await,
            "related" => return self.play(chat, "RELATED", "").await,
            "next" => control("NEXT"),
            "prev" => control("PREV"),
            "pause" => control("PAUSE"),
            "resume" => control("RESUME"),
            "restart" => control("RESTART"),
            "seek" => control("SEEK"),
            "repeat" => control("REPEAT"),
            "sleep" => control("SLEEP"),
            "vol" | "volume" => ("VOLUME", false),
            _ => return self.reply(chat, "Не знаю такую команду. /help").await,
        };
        match self.command(command, argument).await {
            Ok(answer) if !card => {
                self.reply(chat, &format!("✅ {}", view::esc(&answer)))
                    .await
            }
            Ok(_) => {
                self.note(chat, false);
                self.want_card(chat);
            }
            Err(e) => self.reply(chat, &format!("⚠️ {}", view::esc(&e))).await,
        }
    }

    // ---- "Алиса, узнай …" ----

    fn ask_settings(&self) -> crate::ask::Settings {
        self.access.lock().unwrap().ask()
    }

    pub async fn youtube_status(&self) -> Result<admin::YouTubeStatus, String> {
        let json = self
            .command("YTAUTH", "")
            .await
            .map_err(|e| youtube_problem(&e))?;
        serde_json::from_str(&json).map_err(|_| "непонятный ответ soundiya".to_owned())
    }

    /// The sign-in to Yandex Music; the error is soundiya's own.
    pub async fn yandex_status(&self) -> Result<admin::YandexStatus, String> {
        let json = self.command("YMAUTH", "").await?;
        serde_json::from_str(&json).map_err(|_| "непонятный ответ soundiya".to_owned())
    }

    async fn youtube_menu(&self) -> (String, serde_json::Value) {
        let status = self.youtube_status().await;
        admin::youtube_menu(status.as_ref().map_err(String::as_str))
    }

    /// After "🔑 Войти": soundiya waits for the code to be entered; this waits with it and
    /// turns the menu into the signed-in one (or shows why not) when it is over.
    fn watch_youtube_login(self: &Arc<Self>, chat: i64, message_id: i64) {
        const EVERY: Duration = Duration::from_secs(4);
        const LONGEST: Duration = Duration::from_secs(31 * 60);
        let bot = self.clone();
        let task = tokio::spawn(async move {
            let started = Instant::now();
            while started.elapsed() < LONGEST {
                tokio::time::sleep(EVERY).await;
                let Ok(status) = bot.youtube_status().await else {
                    continue;
                };
                if status.signed_in || status.code.is_empty() {
                    let (mut text, keyboard) = admin::youtube_menu(Ok(&status));
                    if status.signed_in {
                        text = format!("✅ Вход в YouTube выполнен.\n\n{text}");
                    }
                    if let Err(e) = bot.api.edit(chat, message_id, &text, Some(keyboard)).await {
                        eprintln!("telegram: youtube menu: {e}");
                    }
                    return;
                }
            }
        });
        if let Some(old) = self
            .youtube_watch
            .lock()
            .unwrap()
            .replace(task.abort_handle())
        {
            old.abort();
        }
    }

    fn talk_menu(&self) -> (String, serde_json::Value) {
        let problem = self.ask_problem.lock().unwrap().clone();
        admin::talk_menu(&self.ask_settings(), problem.as_deref())
    }

    fn ask_menu(&self) -> (String, serde_json::Value) {
        let settings = self.ask_settings();
        let (keys, key_error) = self.ask.pool.status();
        let problem = self.ask_problem.lock().unwrap().clone();
        admin::ask_menu(
            &settings,
            &keys,
            key_error.as_deref(),
            problem.as_deref(),
            crate::ask::clock::local_offset(),
        )
    }

    /// While the owner keeps it on, waits for "узнай …" questions and phrases of the
    /// conversation: a long poll, so soundiya keeps taking them from Alice and hands each over
    /// the moment she has recognized it. A new one cuts the answer to the previous one short.
    pub async fn watch_questions(self: Arc<Self>) {
        const WAIT_MS: u64 = 20_000;
        let mut asking = false;
        let mut current: Option<tokio::task::AbortHandle> = None;
        loop {
            let settings = self.ask_settings();
            if !settings.listens() {
                if asking {
                    // Alice answers again at once, not only when the lease runs out.
                    let _ = self.command("ASKOFF", "").await;
                    asking = false;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
            let argument = settings.questions_argument(WAIT_MS);
            let reply = soundiya::command_within(
                &self.socket,
                "QUESTIONS",
                &argument,
                Duration::from_millis(WAIT_MS + 10_000),
            )
            .await;
            match reply {
                Ok(json) => {
                    asking = true;
                    if self.ask_problem.lock().unwrap().take().is_some() {
                        eprintln!("ask: soundiya takes questions now");
                    }
                    let reply: QuestionsReply = serde_json::from_str(&json).unwrap_or_default();
                    // The owner may have changed something while the poll waited. A question is
                    // answered all the same: Alice was silenced for it.
                    let settings = self.ask_settings();
                    if reply.warm {
                        self.ask.warm(&settings, reply.warm_talk);
                    }
                    let talk = reply
                        .talk
                        .into_iter()
                        .filter_map(|item| {
                            crate::ask::TalkKind::parse(&item.kind).map(|kind| (kind, item.text))
                        })
                        .next_back();
                    let bot = self.clone();
                    let answer = match (talk, reply.questions.into_iter().next_back()) {
                        (Some((kind, said)), _) => Some(tokio::spawn(async move {
                            bot.answer_talk(kind, said, settings).await
                        })),
                        (None, Some(question)) => Some(tokio::spawn(async move {
                            bot.answer_question(question, settings).await
                        })),
                        (None, None) => None,
                    };
                    if let Some(answer) = answer
                        && let Some(old) = current.replace(answer.abort_handle())
                    {
                        old.abort();
                    }
                }
                Err(e) => {
                    let old = e == "unknown command";
                    let problem = if old {
                        "Эта soundiya не знает «узнай» — обновите её (/updates)".to_owned()
                    } else {
                        format!("soundiya: {e}")
                    };
                    {
                        let mut known = self.ask_problem.lock().unwrap();
                        if known.as_deref() != Some(problem.as_str()) {
                            eprintln!("ask: {problem}");
                            *known = Some(problem);
                        }
                    }
                    tokio::time::sleep(Duration::from_secs(if old { 60 } else { 5 })).await;
                }
            }
        }
    }

    /// Lets Alice answer "узнай" herself again at once (the bot is stopping).
    pub async fn stop_questions(&self) {
        if self.ask_settings().listens() {
            let _ = self.command("ASKOFF", "").await;
        }
    }

    async fn answer_question(self: Arc<Self>, question: String, settings: crate::ask::Settings) {
        use crate::ask::Outcome;
        let volume = self.access.lock().unwrap().voice_volume();
        let outcome = self.ask.answer(&question, &settings, volume).await;
        let say = match &outcome {
            Outcome::Spoken { .. } => None,
            Outcome::Text { text, .. } => Some(text.clone()),
            Outcome::Failed { say, why } => {
                self.ask_alert(why).await;
                Some(say.clone())
            }
        };
        if let Some(text) = say.filter(|t| !t.is_empty())
            && let Err(e) = self.command("SAY", &text).await
        {
            eprintln!("ask: say: {e}");
        }
        if settings.copy {
            let line = match &outcome {
                Outcome::Spoken { words, .. } if words.trim().is_empty() => {
                    "💬 (ответ голосом)".to_owned()
                }
                Outcome::Spoken { words: text, .. } | Outcome::Text { text, .. } => {
                    format!("💬 {}", view::esc(text.trim()))
                }
                Outcome::Failed { say, .. } => format!("⚠️ {}", view::esc(say)),
            };
            let copy = format!("🧠 <b>Узнай:</b> {}\n{line}", view::esc(&question));
            for &owner in &self.config.users {
                if let Err(e) = self.api.send(owner, &copy, None, true).await {
                    eprintln!("telegram: ask copy: {e}");
                }
            }
        }
    }

    /// A phrase of the conversation: the agent answers in its voice; when it cannot, Alice says
    /// why (and the conversation may go on with "Алиса, …").
    async fn answer_talk(
        self: Arc<Self>,
        kind: crate::ask::TalkKind,
        said: String,
        settings: crate::ask::Settings,
    ) {
        use crate::ask::{Outcome, TalkKind};
        let volume = self.access.lock().unwrap().voice_volume();
        let outcome = self.ask.talk(kind, &said, &settings, volume).await;
        if let Outcome::Failed { say, why } = &outcome {
            self.ask_alert(why).await;
            if let Err(e) = self.command("SAY", say).await {
                eprintln!("ask: say: {e}");
            }
        }
        if settings.copy {
            let name = view::esc(&settings.name);
            let heard = match kind {
                TalkKind::Start if said.is_empty() => format!("👋 Позвали: {name}"),
                TalkKind::Bye => format!("👋 Прощание: {}", view::esc(&said)),
                _ => format!("🗨 {}", view::esc(&said)),
            };
            let line = match &outcome {
                Outcome::Spoken { words, .. } if words.trim().is_empty() => {
                    format!("💬 <b>{name}:</b> (ответ голосом)")
                }
                Outcome::Spoken { words: text, .. } | Outcome::Text { text, .. } => {
                    format!("💬 <b>{name}:</b> {}", view::esc(text.trim()))
                }
                Outcome::Failed { say, .. } => format!("⚠️ {}", view::esc(say)),
            };
            let copy = format!("{heard}\n{line}");
            for &owner in &self.config.users {
                if let Err(e) = self.api.send(owner, &copy, None, true).await {
                    eprintln!("telegram: talk copy: {e}");
                }
            }
        }
    }

    /// Tells the owners about keys that do not work or limits that ran out, now and then.
    async fn ask_alert(&self, why: &crate::ask::Why) {
        use crate::ask::Why;
        let Some((kind, every)) = why.alert() else {
            return;
        };
        {
            let mut alerts = self.ask_alerts.lock().unwrap();
            if alerts.get(kind).is_some_and(|at| at.elapsed() < every) {
                return;
            }
            alerts.insert(kind, Instant::now());
        }
        let text = match why {
            Why::NoKeys => format!(
                "🧠 «Алиса, узнай …»: нет ключа Gemini.\n\n{}",
                admin::ADD_KEY_HELP
            ),
            Why::Refused => {
                "🧠 «Алиса, узнай …»: Google не принимает ключи Gemini. Посмотри их в /admin."
                    .to_owned()
            }
            Why::Limits(until) => format!(
                "🧠 «Алиса, узнай …»: лимит Gemini исчерпан, восстановится в {}.\n\
                 Ключ из другого проекта Google добавит лимит.\n\n{}",
                crate::ask::clock::local_clock(*until, crate::ask::clock::local_offset()),
                admin::ADD_KEY_HELP
            ),
            _ => return,
        };
        for &owner in &self.config.users {
            if let Err(e) = self.api.send(owner, &text, None, false).await {
                eprintln!("telegram: ask alert: {e}");
            }
        }
    }

    /// The test buttons: a short phrase in the chosen voice — of "узнай" answers, or of the
    /// agent (`agent`).
    async fn test_voice(self: Arc<Self>, chat: i64, agent: bool) {
        use crate::ask::Outcome;
        let settings = self.ask_settings();
        let (voice, phrase) = if agent {
            (
                settings.agent_voice().to_owned(),
                format!("Привет! Я {}. Давай поговорим!", settings.name),
            )
        } else {
            (
                settings.voice.clone(),
                "Привет! Я на связи и готов ответить на вопрос.".to_owned(),
            )
        };
        let problem = if voice == crate::ask::ALICE {
            self.command("SAY", "Привет! Я на связи и готова ответить на вопрос.")
                .await
                .err()
                .map(|e| format!("Алиса не сказала: {e}"))
        } else {
            let volume = self.access.lock().unwrap().voice_volume();
            match self.ask.sample(&voice, &phrase, volume).await {
                Outcome::Failed { say, why } => Some(match why {
                    crate::ask::Why::NoKeys => format!("{say}\n\n{}", admin::ADD_KEY_HELP),
                    crate::ask::Why::Trouble(detail) | crate::ask::Why::Speaker(detail) => {
                        format!("{say}\n<i>{}</i>", view::esc(&detail))
                    }
                    _ => say,
                }),
                _ => None,
            }
        };
        if let Some(problem) = problem
            && let Err(e) = self
                .api
                .send(chat, &format!("⚠️ {problem}"), None, true)
                .await
        {
            eprintln!("telegram: ask test: {e}");
        }
    }

    /// What `chat`'s next message was awaited as (for ten minutes after the button); the wait
    /// ends either way.
    fn take_awaited(&self, chat: i64) -> Option<Input> {
        const WAIT: Duration = Duration::from_secs(10 * 60);
        let mut awaited = self.awaited.lock().unwrap();
        match *awaited {
            Some((waiting, input, since)) if waiting == chat => {
                *awaited = None;
                (since.elapsed() < WAIT).then_some(input)
            }
            _ => None,
        }
    }

    fn await_input(&self, chat: i64, input: Input) {
        *self.awaited.lock().unwrap() = Some((chat, input, Instant::now()));
    }

    /// A message with a Gemini key (or what came after "🔑 Добавить ключ"): deleted from the
    /// chat at once; an owner's key is checked with Google and saved. Only its mask is shown.
    async fn on_key(&self, chat: i64, message_id: i64, role: Role, key: &str) {
        let mut note = String::new();
        if let Err(e) = self.api.delete(chat, message_id).await {
            eprintln!("telegram: deleting a message with a key: {e}");
            note = "\n⚠️ Не смог убрать сообщение с ключом — удали его сам.".into();
        }
        let back = serde_json::json!({"inline_keyboard": [[
            {"text": "⬅️ К «узнай»", "callback_data": "x:ai"}
        ]]});
        let text = if role != Role::Owner {
            format!(
                "🔑 Это похоже на ключ Gemini — убрал его из чата. Ключи добавляет владелец.{note}"
            )
        } else if !crate::ask::keys::valid_key(key) {
            format!(
                "🔑 Это не похоже на ключ Gemini (AIza… из Google AI Studio), сообщение убрал. \
                 Ещё раз: /admin → «узнай» → 🔑 Добавить ключ.{note}"
            )
        } else {
            let mask = view::esc(&crate::ask::keys::mask(key));
            match self.add_gemini_key(key, "Telegram").await {
                Ok((crate::ask::keys::Added::New(n), verdict)) => format!(
                    "✅ Ключ №{n} <code>{mask}</code> сохранён, {}. Бот возьмёт его сам.{note}",
                    view::esc(&verdict)
                ),
                Ok((crate::ask::keys::Added::Already(n), _)) => {
                    format!("Этот ключ уже есть: №{n} <code>{mask}</code>.{note}")
                }
                Err(e) => format!("❌ {}{note}", view::esc(&e)),
            }
        };
        let keyboard = (role == Role::Owner).then_some(back);
        if let Err(e) = self.api.send(chat, &text, keyboard, true).await {
            eprintln!("telegram: key reply: {e}");
        }
    }

    /// The owner's message after "✏️ Изменить": the agent's rules from the next phrase on.
    async fn save_rules(&self, chat: i64, text: &str) {
        let rules = crate::ask::clean_rules(text);
        let settings = {
            let mut access = self.access.lock().unwrap();
            let mut settings = access.ask();
            settings.rules = rules;
            access.ask = Some(settings.clone());
            settings
        };
        if let Err(e) = self.save_access() {
            return self.reply(chat, &format!("⚠️ {}", view::esc(&e))).await;
        }
        let cut = text.chars().count() > crate::ask::MAX_RULES_CHARS;
        let (menu, keyboard) = admin::talk_rules(&settings, false);
        let note = format!(
            "✅ Правила сохранены{} — {} учтёт их со следующей фразы.\n\n{menu}",
            if cut {
                format!(" (обрезаны до {} знаков)", crate::ask::MAX_RULES_CHARS)
            } else {
                String::new()
            },
            view::esc(&settings.name)
        );
        if let Err(e) = self.api.send(chat, &note, Some(keyboard), false).await {
            eprintln!("telegram: rules: {e}");
        }
    }

    /// `/askname Имя`: what the agent of the conversations is called.
    async fn askname_command(&self, chat: i64, argument: &str) {
        let Some(name) = crate::ask::agent_name(argument) else {
            let now = self.ask_settings().name;
            return self
                .reply(
                    chat,
                    &format!(
                        "💬 Собеседника зовут {}.\n\n/askname Имя — другое имя: одно слово из букв, \
                         от 2 до 20. Лучше короткое и чёткое, которое Алиса легко узнаёт: Витя, \
                         Маша, Тоша.",
                        view::esc(&now)
                    ),
                )
                .await;
        };
        {
            let mut access = self.access.lock().unwrap();
            let mut settings = access.ask();
            settings.name = name.clone();
            access.ask = Some(settings);
        }
        if let Err(e) = self.save_access() {
            return self.reply(chat, &format!("⚠️ {}", view::esc(&e))).await;
        }
        self.reply(
            chat,
            &format!(
                "✅ Теперь собеседника зовут {0}: «Алиса, позови {0}» — с ближайшего вопроса \
                 (до 20 секунд).",
                view::esc(&name)
            ),
        )
        .await;
    }

    /// `/askskip`: the topics Alice keeps answering herself.
    async fn askskip_command(&self, chat: i64, argument: &str) {
        const USAGE: &str = "/askskip погод, курс доллар — свой список (начала слов через запятую)\n\
                             /askskip * — список soundiya: погода, курсы, пробки, новости, таймеры, \
                             будильники, напоминания, что играет\n/askskip - — всё в Gemini";
        let Some(skip) = crate::ask::parse_skip(argument) else {
            let now = match self.ask_settings().skip {
                None => "как задано в soundiya".to_owned(),
                Some(list) if list.is_empty() => "никакие — всё уходит в Gemini".to_owned(),
                Some(list) => list.join(", "),
            };
            return self
                .reply(
                    chat,
                    &format!(
                        "🧠 Темы, на которые отвечает сама Алиса: {}\n\n{USAGE}",
                        view::esc(&now)
                    ),
                )
                .await;
        };
        {
            let mut access = self.access.lock().unwrap();
            let mut settings = access.ask();
            settings.skip = skip;
            access.ask = Some(settings);
        }
        if let Err(e) = self.save_access() {
            return self.reply(chat, &format!("⚠️ {}", view::esc(&e))).await;
        }
        self.reply(
            chat,
            "✅ Готово. Новый список действует со следующего вопроса.",
        )
        .await;
    }

    // ---- "Алиса, передай …" ----

    /// While the owner keeps it on, collects "передай …" phrases from soundiya (which keeps
    /// taking them from Alice only as long as this asks) and passes them on.
    pub async fn watch_speaker(self: Arc<Self>) {
        const EVERY: Duration = Duration::from_millis(1500);
        let mut names_at: Option<Instant> = None;
        let mut last_sent: Option<Instant> = None;
        let mut warned = false;
        loop {
            tokio::time::sleep(EVERY).await;
            if !self.access.lock().unwrap().speaker_messages() {
                continue;
            }
            if names_at.is_none_or(|at| at.elapsed() > Duration::from_secs(3600)) {
                let mut names = Vec::new();
                for &id in &self.config.users {
                    if let Some(name) = self.api.first_name(id).await {
                        names.push((id, name));
                    }
                }
                *self.owner_names.lock().unwrap() = names;
                names_at = Some(Instant::now());
            }
            let texts: Vec<String> = match self.command("MESSAGES", "").await {
                Ok(json) => serde_json::from_str(&json).unwrap_or_default(),
                Err(e) => {
                    if !warned {
                        eprintln!("speaker: soundiya does not take messages ({e})");
                        warned = true;
                    }
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    continue;
                }
            };
            warned = false;
            for text in texts {
                let reply = if last_sent.is_some_and(|at| at.elapsed() < Duration::from_secs(10)) {
                    "Подождите немного и повторите".to_owned()
                } else {
                    match self.pass_on(&text).await {
                        Ok(reply) => {
                            last_sent = Some(Instant::now());
                            reply
                        }
                        Err(reply) => reply,
                    }
                };
                if let Err(e) = self.command("SAY", &reply).await {
                    eprintln!("speaker: say: {e}");
                }
            }
        }
    }

    /// Sends one "передай …" message; Ok or Err is what Alice says back.
    async fn pass_on(&self, text: &str) -> Result<String, String> {
        let people: Vec<speaker::Person> = {
            let access = self.access.lock().unwrap();
            let owners = self.owner_names.lock().unwrap();
            owners
                .iter()
                .map(|(id, name)| speaker::Person {
                    id: *id,
                    name: name.clone(),
                })
                .chain(access.listeners.iter().map(|l| speaker::Person {
                    id: l.id,
                    name: l.name.clone(),
                }))
                .collect()
        };
        let (index, words) = speaker::address(text, &people).map_err(|miss| match miss {
            speaker::Miss::Unknown(_) => "Не нашла, кому передать".to_owned(),
            speaker::Miss::Ambiguous => "Таких имён несколько, не поняла кому".to_owned(),
            speaker::Miss::Empty => "Не поняла, что передать".to_owned(),
        })?;
        let person = &people[index];
        let message = format!("🗣 <b>С колонки:</b> {}", view::esc(&words));
        self.api
            .send(person.id, &message, None, false)
            .await
            .map_err(|e| {
                eprintln!("speaker: send: {e}");
                "Не получилось отправить".to_owned()
            })?;
        eprintln!("speaker: passed a message on to {}", person.id);
        // A listener got it: the owners see what was sent from their speaker.
        if !self.config.users.contains(&person.id) {
            let copy = format!(
                "🗣 С колонки → {}: {}",
                view::esc(&person.name),
                view::esc(&words)
            );
            for &owner in &self.config.users {
                let _ = self.api.send(owner, &copy, None, true).await;
            }
        }
        Ok(format!(
            "Отправила в Телеграм. Получатель: {}",
            speaker::spoken_name(&person.name)
        ))
    }

    // ---- voice messages ----

    async fn on_voice(self: Arc<Self>, message: Message) {
        let (Some(from), Some(voice)) = (message.from.as_ref(), message.voice.as_ref()) else {
            return;
        };
        let (user, chat) = (from.id, message.chat.id);
        if message.chat.kind != "private" {
            return;
        }
        let role = self.role(user);
        let (mode, marked) = {
            let access = self.access.lock().unwrap();
            let mode = access.voice_from.unwrap_or(self.config.voice);
            let marked = access
                .listeners
                .iter()
                .find(|l| l.id == user)
                .is_some_and(|l| admin::listener_voice(l, mode));
            (mode, marked)
        };
        match (role, mode) {
            (Role::Stranger, _) => return self.stranger(from, chat).await,
            (_, VoiceFrom::Off) => {
                return self.reply(chat, "🎙 Голосовые на колонку выключены.").await;
            }
            (Role::Listener, _) if !marked => {
                return self
                    .reply(
                        chat,
                        "🎙 Голосовые на колонку тебе не разрешены — попроси владельца.",
                    )
                    .await;
            }
            _ => {}
        }
        if let Err(text) = voice::limits(voice.duration, voice.file_size) {
            return self.reply(chat, text).await;
        }
        if self.voice_busy.swap(true, Ordering::AcqRel) {
            return self
                .reply(chat, "⏳ Ещё играет предыдущее голосовое.")
                .await;
        }
        let status = self
            .api
            .send(chat, "🎙 Включаю голосовое…", None, true)
            .await
            .ok()
            .map(|m| m.message_id);
        let (file_id, seconds) = (voice.file_id.clone(), voice.duration);
        let id = format!("v{chat}-{}", message.message_id);
        let name = from
            .first_name
            .clone()
            .or_else(|| from.username.clone())
            .unwrap_or_else(|| user.to_string());
        // Playing takes up to a minute: other updates go on meanwhile.
        tokio::spawn(async move {
            let result = self.play_voice(&file_id, &id, seconds).await;
            self.voice_busy.store(false, Ordering::Release);
            let text = match &result {
                Ok(()) => format!("🔊 Голосовое проиграно ({seconds} с)."),
                Err(e) => format!("⚠️ Голосовое: {}", view::esc(e)),
            };
            match status {
                Some(id) => {
                    if let Err(e) = self.api.edit(chat, id, &text, None).await {
                        eprintln!("telegram: voice status in {chat}: {e}");
                    }
                }
                None => self.reply(chat, &text).await,
            }
            if result.is_ok() && role == Role::Listener {
                let note = format!(
                    "🎙 {} включил(а) голосовое на колонке ({seconds} с).",
                    view::esc(&name)
                );
                for &owner in &self.config.users {
                    let _ = self.api.send(owner, &note, None, true).await;
                }
            }
        });
    }

    /// Download, decode, hand to soundiya and wait until it has played. The files are gone
    /// when this returns, whatever happened.
    async fn play_voice(&self, file_id: &str, id: &str, seconds: u64) -> Result<(), String> {
        let file = self
            .api
            .get_file(file_id)
            .await
            .map_err(|e| e.to_string())?;
        let path = file.file_path.ok_or("Telegram не отдал файл")?;
        let data = self
            .api
            .download(&path, voice::MAX_FILE as usize)
            .await
            .map_err(|e| e.to_string())?;
        let files = voice::Files::new(id);
        files.write_ogg(&data)?;
        files.decode(&self.config.gst).await?;
        let percent = self.access.lock().unwrap().voice_volume();
        eprintln!("{}", files.level(percent)?);
        let pcm = files.pcm.to_str().ok_or("bad path")?;
        self.command("VOICE", pcm).await.map_err(|e| {
            if e == "unknown command" {
                "эта soundiya не умеет голосовые — обнови её через /updates".to_owned()
            } else {
                e
            }
        })?;
        // soundiya has read and deleted the file; it reports `voice` until the message is over.
        let deadline = Instant::now() + Duration::from_secs(seconds + 15);
        tokio::time::sleep(Duration::from_millis(500)).await;
        while Instant::now() < deadline {
            match self.state().await {
                Ok(state) if !state.voice => return Ok(()),
                _ => tokio::time::sleep(Duration::from_millis(500)).await,
            }
        }
        Ok(())
    }

    /// Starts something new; the card follows when the first track starts.
    async fn play(&self, chat: i64, command: &str, argument: &str) {
        let what = match command {
            "FAV" => "❤️ Включаю лайки…".to_owned(),
            "YTLIKES" => "❤️ Включаю лайки YouTube…".to_owned(),
            "YTPLAY" => format!(
                "▶️ Ищу на YouTube «{}»…",
                view::esc(&soundiya::clean_argument(argument))
            ),
            "RELATED" => "🔀 Ищу похожие…".to_owned(),
            "TOP" | "TRENDING" => "📈 Включаю чарт…".to_owned(),
            _ => format!(
                "🔎 Ищу «{}»…",
                view::esc(&soundiya::clean_argument(argument))
            ),
        };
        match self.command(command, argument).await {
            Ok(_) => {
                self.note(chat, true);
                self.reply(chat, &what).await;
            }
            Err(e) => self.reply(chat, &format!("⚠️ {}", view::esc(&e))).await,
        }
    }

    async fn send_queue(&self, chat: i64) {
        match self.state().await {
            Ok(state) => {
                let (text, keyboard) = view::queue(&state, view::page_of_current(&state));
                if let Err(e) = self.api.send(chat, &text, Some(keyboard), true).await {
                    eprintln!("telegram: queue in {chat}: {e}");
                }
            }
            Err(e) => self.reply(chat, &format!("⚠️ {}", view::esc(&e))).await,
        }
    }

    async fn answer(&self, query: &CallbackQuery, text: &str) {
        if let Err(e) = self.api.answer(&query.id, text).await {
            eprintln!("telegram: answer: {e}");
        }
    }

    async fn on_callback(self: Arc<Self>, query: CallbackQuery) {
        let role = self.role(query.from.id);
        if role == Role::Stranger {
            // Old buttons of someone whose access was taken away, or a forged callback.
            return self
                .answer(
                    &query,
                    "🔒 Нет доступа. Напиши боту сообщение, чтобы попросить его.",
                )
                .await;
        }
        let (Some(message), Some(data)) = (query.message.as_ref(), query.data.as_deref()) else {
            return self.answer(&query, "").await;
        };
        let (chat, message_id) = (message.chat.id, message.message_id);
        let (kind, value) = data.split_once(':').unwrap_or((data, ""));
        if matches!(kind, "u" | "a" | "x") && role != Role::Owner {
            return self.answer(&query, "⛔ Только владелец").await;
        }
        match kind {
            "c" => {
                let result = match value {
                    "prev" => self.command("PREV", "").await,
                    "next" => self.command("NEXT", "").await,
                    "back" => {
                        self.command("SEEK", &(-view::SEEK_SECONDS).to_string())
                            .await
                    }
                    "fwd" => self.command("SEEK", &view::SEEK_SECONDS.to_string()).await,
                    "voldown" => {
                        self.command("VOLUME", &format!("-{}", view::VOLUME_STEP))
                            .await
                    }
                    "volup" => {
                        self.command("VOLUME", &format!("+{}", view::VOLUME_STEP))
                            .await
                    }
                    "resume" => self.command("RESUME", "").await,
                    "fav" => self.command("FAV", "").await,
                    "toggle" => match self.state().await {
                        Ok(s) if s.playing() => self.command("PAUSE", "").await,
                        Ok(_) => self.command("RESUME", "").await,
                        Err(e) => Err(e),
                    },
                    "repeat" => match self.state().await {
                        Ok(s) => {
                            self.command("REPEAT", if s.repeat { "off" } else { "on" })
                                .await
                        }
                        Err(e) => Err(e),
                    },
                    _ => Err("неизвестная кнопка".into()),
                };
                if result.is_ok() && matches!(value, "prev" | "next" | "fav" | "resume") {
                    self.note(query.from.id, matches!(value, "fav" | "resume"));
                }
                match result {
                    // "volume 50%" from soundiya, as a toast.
                    Ok(text) if value.starts_with("vol") => {
                        let level = text.trim_start_matches("volume ");
                        self.answer(&query, &format!("🔊 {level}")).await;
                    }
                    Ok(_) => self.answer(&query, "").await,
                    Err(e) => self.answer(&query, &format!("⚠️ {e}")).await,
                }
                self.wake.notify_one();
            }
            "m" => {
                if value == "sleep" {
                    self.sleep_menus.lock().unwrap().insert(chat);
                } else {
                    self.sleep_menus.lock().unwrap().remove(&chat);
                }
                self.answer(&query, "").await;
                let state = self.state().await;
                let (text, keyboard) = self.card_for(chat, &state);
                if let Err(e) = self.api.edit(chat, message_id, &text, Some(keyboard)).await {
                    eprintln!("telegram: card menu: {e}");
                }
            }
            "s" => {
                // Only the offered choices: a forged callback carries anything.
                let offered = value == "off"
                    || value
                        .parse::<u32>()
                        .is_ok_and(|m| view::SLEEP_MINUTES.contains(&m));
                if !offered {
                    return self.answer(&query, "").await;
                }
                self.sleep_menus.lock().unwrap().remove(&chat);
                let toast = if value == "off" {
                    "Таймер отменён".to_owned()
                } else {
                    format!("😴 Выключу через {value} мин")
                };
                match self.command("SLEEP", value).await {
                    Ok(_) => self.answer(&query, &toast).await,
                    Err(e) => self.answer(&query, &format!("⚠️ {e}")).await,
                }
                // The timer starts a moment later in soundiya; give it that moment.
                tokio::time::sleep(Duration::from_millis(300)).await;
                let state = self.state().await;
                let (text, keyboard) = self.card_for(chat, &state);
                let _ = self.api.edit(chat, message_id, &text, Some(keyboard)).await;
            }
            "q" => {
                self.answer(&query, "").await;
                match self.state().await {
                    // From the card: a queue message of its own, at the playing track.
                    Ok(state) if value == "-" => {
                        let (text, keyboard) = view::queue(&state, view::page_of_current(&state));
                        let _ = self.api.send(chat, &text, Some(keyboard), true).await;
                    }
                    Ok(state) => {
                        let page = value.parse().unwrap_or(0);
                        let (text, keyboard) = view::queue(&state, page);
                        let _ = self.api.edit(chat, message_id, &text, Some(keyboard)).await;
                    }
                    Err(e) => self.answer(&query, &format!("⚠️ {e}")).await,
                }
            }
            "j" => {
                let Ok(n) = value.parse::<usize>() else {
                    return self.answer(&query, "").await;
                };
                match self.command("JUMP", &n.to_string()).await {
                    Ok(_) => {
                        self.note(query.from.id, false);
                        self.answer(&query, &format!("▶️ Трек {n}")).await;
                    }
                    Err(e) => return self.answer(&query, &format!("⚠️ {e}")).await,
                }
                // Redraw the queue with the new mark without holding up other updates.
                let bot = self.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(JUMP_REDRAW_AFTER).await;
                    if let Ok(state) = bot.state().await {
                        let (text, keyboard) = view::queue(&state, (n - 1) / view::PAGE);
                        let _ = bot.api.edit(chat, message_id, &text, Some(keyboard)).await;
                    }
                });
            }
            "u" => self.on_update_button(&query, chat, message_id, value).await,
            "a" => self.on_access_button(&query, chat, message_id, value).await,
            // Speaking takes seconds: the other updates must not wait for it.
            "x" if value == "ait" || value == "acht" => {
                self.answer(&query, "🔊 Сейчас колонка скажет пару слов")
                    .await;
                tokio::spawn(self.clone().test_voice(chat, value == "acht"));
            }
            "x" => {
                self.on_admin_button(&query, chat, message_id, value).await;
                // A YouTube code was asked for: wait for it to be entered (see the menu).
                if value == "ytl" {
                    self.watch_youtube_login(chat, message_id);
                }
            }
            _ => self.answer(&query, "").await,
        }
    }

    // ---- access ----

    /// Remembers who gave a command that may change the track (see `recipients`).
    fn note(&self, user: i64, loads: bool) {
        *self.last_action.lock().unwrap() = Some(Action {
            user,
            at: Instant::now(),
            loads,
        });
    }

    async fn voice_command(&self, chat: i64, argument: &str) {
        let describe = admin::mode_text;
        let chosen = match argument.trim().to_lowercase().as_str() {
            "all" | "все" => VoiceFrom::All,
            "owners" | "owner" | "владелец" => VoiceFrom::Owners,
            "off" | "выкл" => VoiceFrom::Off,
            _ => {
                let now = self
                    .access
                    .lock()
                    .unwrap()
                    .voice_from
                    .unwrap_or(self.config.voice);
                return self
                    .reply(
                        chat,
                        &format!(
                            "🎙 Голосовые на колонку: {}.\n/voice all — все слушатели, \
                             /voice owners — отмеченные в /admin, /voice off — никто",
                            describe(now)
                        ),
                    )
                    .await;
            }
        };
        self.access.lock().unwrap().voice_from = Some(chosen);
        if let Err(e) = self.save_access() {
            return self.reply(chat, &format!("⚠️ {}", view::esc(&e))).await;
        }
        self.reply(
            chat,
            &format!("🎙 Голосовые на колонку: {}.", describe(chosen)),
        )
        .await;
    }

    async fn voicevol_command(&self, chat: i64, argument: &str) {
        let (min, max) = (voice::VOLUME_MIN, voice::VOLUME_MAX);
        let Ok(percent) = argument.trim().trim_end_matches('%').parse::<u16>() else {
            let now = self.access.lock().unwrap().voice_volume();
            return self
                .reply(
                    chat,
                    &format!(
                        "🎙 Громкость голосовых: {now} %.\n\
                         Голосовые сами выравниваются до одного уровня, а это поправка к нему.\n\
                         /voicevol {min}…{max}, например /voicevol 150"
                    ),
                )
                .await;
        };
        if !(min..=max).contains(&percent) {
            return self
                .reply(
                    chat,
                    &format!("⚠️ От {min} до {max} %, например /voicevol 150"),
                )
                .await;
        }
        self.access.lock().unwrap().voice_volume = Some(percent);
        if let Err(e) = self.save_access() {
            return self.reply(chat, &format!("⚠️ {}", view::esc(&e))).await;
        }
        self.reply(chat, &format!("🎙 Громкость голосовых: {percent} %."))
            .await;
    }

    async fn notify_command(&self, chat: i64, argument: &str) {
        let muted = match argument.trim().to_lowercase().as_str() {
            "off" | "выкл" | "0" => true,
            "on" | "вкл" | "1" => false,
            _ => {
                let off = self.access.lock().unwrap().muted.contains(&chat);
                let state = if off {
                    "🔕 выключены"
                } else {
                    "🔔 включены"
                };
                return self
                    .reply(
                        chat,
                        &format!("Уведомления о новых треках {state}.\n/notify on или /notify off"),
                    )
                    .await;
            }
        };
        self.access.lock().unwrap().set_muted(chat, muted);
        if let Err(e) = self.save_access() {
            return self.reply(chat, &format!("⚠️ {}", view::esc(&e))).await;
        }
        let text = if muted {
            "🔕 Уведомления о новых треках выключены. Что играет — /now."
        } else {
            "🔔 Уведомления о новых треках включены."
        };
        self.reply(chat, text).await;
    }

    fn role(&self, user: i64) -> Role {
        if self.config.allowed(user) {
            Role::Owner
        } else if self.access.lock().unwrap().contains(user) {
            Role::Listener
        } else {
            Role::Stranger
        }
    }

    fn save_access(&self) -> Result<(), String> {
        let access = self.access.lock().unwrap().clone();
        access.save(&self.access_path)
    }

    /// Someone not on any list wrote: one request per person goes to the owners.
    async fn stranger(&self, from: &User, chat: i64) {
        let name = access::clean_name(from.first_name.as_deref().unwrap_or(""), from.id);
        {
            let mut requests = self.requests.lock().unwrap();
            requests.retain(|_, r| !r.expired());
            // Asked a moment ago or refused recently: silence, so nobody can spam the owners.
            if requests.contains_key(&from.id) || requests.len() >= MAX_REQUESTS {
                return;
            }
            let request = Request {
                name: name.clone(),
                at: Instant::now(),
                refused: false,
            };
            requests.insert(from.id, request);
        }
        eprintln!("bot: access request from user {}", from.id);
        self.reply(
            chat,
            "🔒 Это личный пульт колонки. Запрос на доступ отправлен владельцу — дождись ответа.",
        )
        .await;
        let username = from
            .username
            .as_deref()
            .map(|u| format!(" (@{})", view::esc(&access::clean_name(u, from.id))))
            .unwrap_or_default();
        let text = format!(
            "👤 Просит доступ к музыке: <b>{}</b>{username}, id <code>{}</code>",
            view::esc(&name),
            from.id
        );
        let keyboard = serde_json::json!({"inline_keyboard": [[
            {"text": "✅ Разрешить", "callback_data": format!("a:y:{}", from.id)},
            {"text": "⛔ Отклонить", "callback_data": format!("a:n:{}", from.id)},
        ]]});
        for &owner in &self.config.users {
            if let Err(e) = self
                .api
                .send(owner, &text, Some(keyboard.clone()), false)
                .await
            {
                eprintln!("telegram: access request: {e}");
            }
        }
    }

    fn users_view(&self) -> (String, serde_json::Value) {
        let access = self.access.lock().unwrap();
        let mut text = String::from("👥 <b>Доступ к музыке</b>\n\nВладельцы: ");
        text += &self
            .config
            .users
            .iter()
            .map(|id| format!("<code>{id}</code>"))
            .collect::<Vec<_>>()
            .join(", ");
        if access.listeners.is_empty() {
            text += "\nСлушателей нет. Кто напишет боту — придёт запрос с кнопками.";
        } else {
            text += "\n\nСлушатели (музыка, без обновлений и прав):";
            for l in &access.listeners {
                text += &format!("\n• {} — <code>{}</code>", view::esc(&l.name), l.id);
            }
        }
        let rows: Vec<serde_json::Value> = access
            .listeners
            .iter()
            .map(|l| serde_json::json!([{"text": format!("❌ {}", l.name), "callback_data": format!("a:d:{}", l.id)}]))
            .collect();
        (text, serde_json::json!({"inline_keyboard": rows}))
    }

    // ---- the owner's menu ----

    fn voice_mode(&self) -> VoiceFrom {
        self.access
            .lock()
            .unwrap()
            .voice_from
            .unwrap_or(self.config.voice)
    }

    async fn send_admin(&self, chat: i64) {
        // The mode first: `voice_mode` takes the same lock.
        let mode = self.voice_mode();
        let (text, keyboard) = self.admin_home(&self.access.lock().unwrap(), mode);
        if let Err(e) = self.api.send(chat, &text, Some(keyboard), true).await {
            eprintln!("telegram: admin: {e}");
        }
    }

    /// `x:` buttons; only owners get here. Every press is checked against the current list,
    /// so a forged or stale button changes nothing it should not.
    async fn on_admin_button(
        &self,
        query: &CallbackQuery,
        chat: i64,
        message_id: i64,
        value: &str,
    ) {
        let (action, arg) = value.split_once(':').unwrap_or((value, ""));
        let id = arg.parse::<i64>().ok();
        let mode = self.voice_mode();
        let mut toast = String::new();
        let view = match (action, id) {
            ("home", _) => Some(self.admin_home(&self.access.lock().unwrap(), mode)),
            ("list", _) => Some(admin::list(
                &self.access.lock().unwrap(),
                &self.config.users,
                mode,
            )),
            ("vm", _) => {
                let next = admin::next_mode(mode);
                self.access.lock().unwrap().voice_from = Some(next);
                toast = format!("🎙 Голосовые: {}", admin::mode_text(next));
                Some(self.admin_home(&self.access.lock().unwrap(), next))
            }
            ("vv", _) if matches!(arg, "+" | "-") => {
                let mut access = self.access.lock().unwrap();
                let level = admin::step_volume(access.voice_volume(), arg == "+");
                access.voice_volume = Some(level);
                toast = format!("🎙 {level} %");
                Some(self.admin_home(&access, mode))
            }
            ("sm", _) => {
                let mut access = self.access.lock().unwrap();
                let on = !access.speaker_messages();
                access.speaker_messages = Some(on);
                toast = if on {
                    "🗣 «Алиса, передай …» включено"
                } else {
                    "🗣 «Алиса, передай …» выключено"
                }
                .to_owned();
                Some(self.admin_home(&access, mode))
            }
            ("pn", _) => {
                let mut access = self.access.lock().unwrap();
                let on = !access.panel();
                access.panel = Some(on);
                toast = if on {
                    "🌐 Веб-панель включена"
                } else {
                    "🌐 Веб-панель выключена"
                }
                .to_owned();
                Some(self.admin_home(&access, mode))
            }
            ("pin", _) => {
                let result = self.panel.auth.lock().unwrap().new_pin();
                toast = match result {
                    Ok(()) => "🔑 Новый PIN: все браузеры вышли".to_owned(),
                    Err(e) => format!("⚠️ {e}"),
                };
                Some(self.admin_home(&self.access.lock().unwrap(), mode))
            }
            ("upd", _) => {
                self.answer(query, "").await;
                return self.updates_status(chat).await;
            }
            ("tz", _) => {
                let zone = self.time_zone();
                Some(admin::zones_menu(zone.as_deref(), crate::ask::clock::now()))
            }
            ("tzs", _) => {
                let id = (arg != "-").then_some(arg);
                toast = match self.set_time_zone(id) {
                    Ok(()) => format!(
                        "🕐 {}",
                        id.and_then(crate::ask::clock::zone)
                            .map_or("Как на часах колонки", |z| z.name)
                    ),
                    Err(e) => format!("⚠️ {e}"),
                };
                let zone = self.time_zone();
                Some(admin::zones_menu(zone.as_deref(), crate::ask::clock::now()))
            }
            ("ai", _) => {
                // Also "✖ Отмена" while a key is awaited.
                self.take_awaited(chat);
                Some(self.ask_menu())
            }
            ("aka", _) => {
                self.await_input(chat, Input::Key);
                Some(admin::ask_add_key())
            }
            ("aio" | "aic", _) => {
                let turned_off = {
                    let mut access = self.access.lock().unwrap();
                    let mut settings = access.ask();
                    if action == "aio" {
                        settings.on = !settings.on;
                        toast = if settings.on {
                            "🧠 «Алиса, узнай …» включено"
                        } else {
                            "🧠 «Алиса, узнай …» выключено"
                        }
                        .to_owned();
                    } else {
                        settings.copy = !settings.copy;
                        toast = if settings.copy {
                            "📨 Вопросы и ответы будут приходить сюда"
                        } else {
                            "📨 Копии выключены"
                        }
                        .to_owned();
                    }
                    let turned_off = action == "aio" && !settings.listens();
                    access.ask = Some(settings);
                    turned_off
                };
                // Alice answers "узнай" herself from this moment, not after the poll ends.
                if turned_off {
                    let _ = self.command("ASKOFF", "").await;
                }
                Some(self.ask_menu())
            }
            ("yt", _) => Some(self.youtube_menu().await),
            ("ytl", _) => {
                if let Err(e) = self.command("YTLOGIN", "").await {
                    toast = format!("⚠️ {}", youtube_problem(&e));
                }
                Some(self.youtube_menu().await)
            }
            ("ytx", _) => {
                if self.command("YTLOGOUT", "").await.is_ok() {
                    toast = "🚪 Вышли из YouTube".to_owned();
                }
                Some(self.youtube_menu().await)
            }
            ("ytp", _) => {
                toast = match self.command("YTLIKES", "").await {
                    Ok(_) => "❤️ Включаю лайки YouTube".to_owned(),
                    Err(e) => format!("⚠️ {}", youtube_problem(&e)),
                };
                Some(self.youtube_menu().await)
            }
            ("ach", _) => {
                self.take_awaited(chat);
                Some(self.talk_menu())
            }
            ("acho", _) => {
                let turned_off = {
                    let mut access = self.access.lock().unwrap();
                    let mut settings = access.ask();
                    settings.talk = !settings.talk;
                    toast = if settings.talk {
                        format!(
                            "💬 Разговор с {} включён",
                            crate::ask::instrumental(&settings.name)
                        )
                    } else {
                        "💬 Разговор выключен".to_owned()
                    };
                    let turned_off = !settings.listens();
                    access.ask = Some(settings);
                    turned_off
                };
                if turned_off {
                    let _ = self.command("ASKOFF", "").await;
                }
                Some(self.talk_menu())
            }
            ("achv", _) => Some(admin::talk_voices(&self.access.lock().unwrap().ask())),
            ("achc", _) => Some(admin::talk_characters(&self.access.lock().unwrap().ask())),
            ("achcs", _) => {
                let mut access = self.access.lock().unwrap();
                if crate::ask::CHARACTERS.iter().any(|c| c.id == arg) {
                    let mut settings = access.ask();
                    settings.character = arg.to_owned();
                    toast = format!(
                        "🎭 Характер: {}",
                        crate::ask::character(arg).title(settings.she)
                    );
                    access.ask = Some(settings);
                }
                Some(admin::talk_characters(&access.ask()))
            }
            ("achg", _) => Some(admin::talk_gender(&self.access.lock().unwrap().ask())),
            ("achgs", _) if matches!(arg, "he" | "she") => {
                let mut access = self.access.lock().unwrap();
                let mut settings = access.ask();
                settings.she = arg == "she";
                toast = format!(
                    "👤 {}: {}",
                    settings.name,
                    if settings.she { "она" } else { "он" }
                );
                access.ask = Some(settings);
                Some(admin::talk_gender(&access.ask()))
            }
            ("achr", _) => {
                // Also "✖️ Отмена" while the rules are awaited.
                self.take_awaited(chat);
                Some(admin::talk_rules(&self.access.lock().unwrap().ask(), false))
            }
            ("achre", _) => {
                self.await_input(chat, Input::Rules);
                Some(admin::talk_rules(&self.access.lock().unwrap().ask(), true))
            }
            ("achrc", _) => {
                let mut access = self.access.lock().unwrap();
                let mut settings = access.ask();
                settings.rules.clear();
                access.ask = Some(settings);
                toast = "🗑 Свои правила удалены".to_owned();
                Some(admin::talk_rules(&access.ask(), false))
            }
            ("achp", _) => Some(admin::talk_prompt(&self.access.lock().unwrap().ask())),
            ("achvs", _) => {
                let mut access = self.access.lock().unwrap();
                if crate::ask::VOICES.iter().any(|v| v.id == arg) {
                    let mut settings = access.ask();
                    settings.talk_voice = arg.to_owned();
                    access.ask = Some(settings);
                    toast = format!("🗣 Голос: {}", crate::ask::voice_name(arg));
                }
                Some(admin::talk_voices(&access.ask()))
            }
            ("acha", _) => Some(admin::talk_ages(&self.access.lock().unwrap().ask())),
            ("achas", Some(age)) => {
                let mut access = self.access.lock().unwrap();
                let age = u8::try_from(age)
                    .ok()
                    .filter(|a| *a == 0 || crate::ask::CHILD_AGES.contains(a));
                if let Some(age) = age {
                    let mut settings = access.ask();
                    settings.child_age = age;
                    access.ask = Some(settings);
                    toast = if age == 0 {
                        "👶 Детский режим выключен".to_owned()
                    } else {
                        format!("👶 Детский режим: {}", crate::ask::years(age))
                    };
                }
                Some(admin::talk_ages(&access.ask()))
            }
            ("achm", _) => {
                {
                    let mut access = self.access.lock().unwrap();
                    let mut settings = access.ask();
                    settings.talk_minutes = admin::next_talk_minutes(settings.talk_minutes);
                    toast = format!(
                        "⏱ Разговор: {}",
                        crate::ask::talk_length(settings.talk_minutes)
                    );
                    access.ask = Some(settings);
                }
                Some(self.talk_menu())
            }
            ("aiv", _) => Some(admin::ask_voices(&self.access.lock().unwrap().ask())),
            ("aivs", _) => {
                let known =
                    arg == crate::ask::ALICE || crate::ask::VOICES.iter().any(|v| v.id == arg);
                let mut access = self.access.lock().unwrap();
                if known {
                    let mut settings = access.ask();
                    settings.voice = arg.to_owned();
                    access.ask = Some(settings);
                    toast = format!("🗣 Голос: {}", crate::ask::voice_name(arg));
                }
                Some(admin::ask_voices(&access.ask()))
            }
            ("aik", _) => Some(admin::ask_keys(&self.ask.pool.status().0)),
            ("aikd", _) => {
                let keys = self.ask.pool.status().0;
                admin::ask_confirm_remove(&keys, arg).or_else(|| {
                    toast = "Список ключей изменился".into();
                    Some(admin::ask_keys(&keys))
                })
            }
            ("aikD", _) => {
                let keys = self.ask.pool.status().0;
                toast = match admin::key_at(&keys, arg) {
                    Some(number) => match crate::ask::keys::remove(self.ask.keys_path(), number) {
                        Ok(mask) => format!("🗑 Ключ {mask} удалён"),
                        Err(e) => format!("⚠️ {e}"),
                    },
                    None => "Список ключей изменился".into(),
                };
                Some(self.ask_menu())
            }
            ("l", Some(id)) => admin::listener(&self.access.lock().unwrap(), mode, id),
            ("v", Some(id)) => {
                let mut access = self.access.lock().unwrap();
                admin::toggle_voice(&mut access, mode, id).and_then(|allowed| {
                    toast = if allowed {
                        "🎙 Голосовые разрешены"
                    } else {
                        "🎙 Голосовые запрещены"
                    }
                    .to_owned();
                    if mode != VoiceFrom::Owners {
                        toast += " · режим: отмеченным";
                    }
                    admin::listener(&access, VoiceFrom::Owners, id)
                })
            }
            ("n", Some(id)) => {
                let mut access = self.access.lock().unwrap();
                if access.contains(id) {
                    let muted = !access.muted.contains(&id);
                    access.set_muted(id, muted);
                    toast = if muted {
                        "🔕 Уведомления выключены"
                    } else {
                        "🔔 Уведомления включены"
                    }
                    .into();
                }
                admin::listener(&access, mode, id)
            }
            ("d", Some(id)) => admin::confirm_remove(&self.access.lock().unwrap(), id),
            ("D", Some(id)) => match self.revoke(id).await {
                Ok(name) => {
                    toast = format!("Доступ закрыт: {name}");
                    Some(admin::list(
                        &self.access.lock().unwrap(),
                        &self.config.users,
                        mode,
                    ))
                }
                Err(e) => {
                    toast = format!("⚠️ {e}");
                    Some(admin::list(
                        &self.access.lock().unwrap(),
                        &self.config.users,
                        mode,
                    ))
                }
            },
            _ => None,
        };
        if matches!(
            action,
            "vm" | "vv"
                | "v"
                | "n"
                | "sm"
                | "pn"
                | "aio"
                | "aic"
                | "aivs"
                | "acho"
                | "achvs"
                | "achas"
                | "achm"
                | "achcs"
                | "achgs"
                | "achrc"
        ) && let Err(e) = self.save_access()
        {
            toast = format!("⚠️ {e}");
        }
        let Some((text, keyboard)) = view else {
            // A listener removed meanwhile, or a forged button: back to the list.
            self.answer(query, "Этого слушателя уже нет").await;
            let (text, keyboard) =
                admin::list(&self.access.lock().unwrap(), &self.config.users, mode);
            let _ = self.api.edit(chat, message_id, &text, Some(keyboard)).await;
            return;
        };
        self.answer(query, &toast).await;
        if let Err(e) = self.api.edit(chat, message_id, &text, Some(keyboard)).await {
            eprintln!("telegram: admin menu: {e}");
        }
    }

    async fn send_users(&self, chat: i64) {
        let (text, keyboard) = self.users_view();
        if let Err(e) = self.api.send(chat, &text, Some(keyboard), true).await {
            eprintln!("telegram: users: {e}");
        }
    }

    async fn grant(&self, id: i64, name: &str) -> Result<String, String> {
        if self.config.allowed(id) {
            return Err("это владелец, у него и так полный доступ".into());
        }
        let name = {
            let mut access = self.access.lock().unwrap();
            if !access.add(id, name) {
                return Err("неверный id".into());
            }
            access
                .listeners
                .iter()
                .find(|l| l.id == id)
                .map(|l| l.name.clone())
                .unwrap_or_default()
        };
        self.save_access()?;
        self.requests.lock().unwrap().remove(&id);
        eprintln!("bot: access granted to user {id}");
        let welcome = format!("✅ Доступ к пульту открыт!\n\n{}", view::HELP);
        if let Err(e) = self.api.send(id, &welcome, None, false).await {
            eprintln!("telegram: welcome for {id}: {e}");
        }
        Ok(name)
    }

    async fn revoke(&self, id: i64) -> Result<String, String> {
        let removed = self
            .access
            .lock()
            .unwrap()
            .remove(id)
            .ok_or("такого слушателя нет")?;
        // May ask again right away.
        self.requests.lock().unwrap().remove(&id);
        self.save_access()?;
        eprintln!("bot: access revoked from user {id}");
        let _ = self
            .api
            .send(id, "Доступ к пульту закрыт.", None, true)
            .await;
        self.cards.lock().unwrap().remove(&id);
        Ok(removed.name)
    }

    async fn allow_command(&self, chat: i64, argument: &str) {
        let (id, name) = argument
            .split_once(char::is_whitespace)
            .unwrap_or((argument, ""));
        let Ok(id) = id.parse::<i64>() else {
            return self
                .reply(
                    chat,
                    "Напиши: /allow ID [имя]. ID пришлёт бот, когда человек напишет ему /start.",
                )
                .await;
        };
        match self.grant(id, name).await {
            Ok(name) => {
                self.reply(
                    chat,
                    &format!("✅ {} теперь может управлять музыкой.", view::esc(&name)),
                )
                .await
            }
            Err(e) => self.reply(chat, &format!("⚠️ {}", view::esc(&e))).await,
        }
    }

    async fn deny_command(&self, chat: i64, argument: &str) {
        let Ok(id) = argument.trim().parse::<i64>() else {
            return self.reply(chat, "Напиши: /deny ID (список — /users)").await;
        };
        match self.revoke(id).await {
            Ok(name) => {
                self.reply(chat, &format!("Доступ у {} закрыт.", view::esc(&name)))
                    .await
            }
            Err(e) => self.reply(chat, &format!("⚠️ {}", view::esc(&e))).await,
        }
    }

    async fn on_access_button(
        &self,
        query: &CallbackQuery,
        chat: i64,
        message_id: i64,
        value: &str,
    ) {
        let (action, id) = value.split_once(':').unwrap_or((value, ""));
        let Ok(id) = id.parse::<i64>() else {
            return self.answer(query, "").await;
        };
        let pending = self
            .requests
            .lock()
            .unwrap()
            .get(&id)
            .map(|r| r.name.clone());
        match action {
            "y" => match self.grant(id, pending.as_deref().unwrap_or("")).await {
                Ok(name) => {
                    self.answer(query, "Доступ выдан").await;
                    let text = format!(
                        "✅ {} теперь может управлять музыкой. Забрать — /users",
                        view::esc(&name)
                    );
                    let _ = self.api.edit(chat, message_id, &text, None).await;
                }
                Err(e) => self.answer(query, &format!("⚠️ {e}")).await,
            },
            "n" => {
                // Kept as refused: the same person may ask again only after `REFUSED_FOR`.
                let refused = Request {
                    name: pending.clone().unwrap_or_else(|| format!("id {id}")),
                    at: Instant::now(),
                    refused: true,
                };
                self.requests.lock().unwrap().insert(id, refused);
                self.answer(query, "Отклонено").await;
                let name = pending.unwrap_or_else(|| format!("id {id}"));
                let text = format!("⛔ Запрос от {} отклонён.", view::esc(&name));
                let _ = self.api.edit(chat, message_id, &text, None).await;
            }
            "d" => {
                match self.revoke(id).await {
                    Ok(_) => self.answer(query, "Доступ закрыт").await,
                    Err(e) => self.answer(query, &format!("⚠️ {e}")).await,
                }
                let (text, keyboard) = self.users_view();
                let _ = self.api.edit(chat, message_id, &text, Some(keyboard)).await;
            }
            _ => self.answer(query, "").await,
        }
    }

    // ---- soundiya updates ----

    pub async fn watch_updates(self: Arc<Self>) {
        if self.github.is_none() {
            return;
        }
        tokio::time::sleep(UPDATES_FIRST).await;
        loop {
            self.check_updates().await;
            tokio::time::sleep(UPDATES_EVERY).await;
        }
    }

    async fn fetch_updates(&self) -> (Option<Release>, Option<updates::Issue>) {
        let Some(github) = &self.github else {
            return (None, None);
        };
        let release = github
            .latest()
            .await
            .map_err(|e| eprintln!("updates: latest release: {e}"))
            .ok();
        let issue = match self.config.watch_issue {
            0 => None,
            n => github
                .issue(n)
                .await
                .map_err(|e| eprintln!("updates: issue #{n}: {e}"))
                .ok(),
        };
        (release, issue)
    }

    async fn fetch_bot_release(&self) -> Option<BotRelease> {
        self.github
            .as_ref()?
            .bot_latest()
            .await
            .map_err(|e| eprintln!("updates: the bot's latest release: {e}"))
            .ok()
    }

    /// Tells the users what is new since the last check; the very first check only takes note.
    async fn check_updates(&self) {
        let ((release, issue), bot, installed) = tokio::join!(
            self.fetch_updates(),
            self.fetch_bot_release(),
            updates::installed(&self.config.soundiya_bin)
        );
        let first = Seen::load(&self.seen_path).is_none();
        let mut seen = Seen::load(&self.seen_path).unwrap_or_default();
        let news = updates::news(
            &seen,
            release.as_ref(),
            issue.as_ref(),
            self.config.watch_issue,
        );
        // Offered only where the button works.
        let bot_news = updates::bot_news(&seen, bot.as_ref(), VERSION)
            .filter(|_| selfupdate::installed(&self.config.install_dir));
        // The release already installed (by hand, say) is no news.
        let soundiya_news = news
            .release
            .as_ref()
            .filter(|r| !installed.as_ref().is_some_and(|i| i.is(r)));
        if !first {
            for &user in &self.config.users {
                if let Some(r) = soundiya_news {
                    let (text, buttons) = release_offer(r);
                    let keyboard = serde_json::json!({ "inline_keyboard": [buttons] });
                    if let Err(e) = self.api.send(user, &text, Some(keyboard), false).await {
                        eprintln!("telegram: release news: {e}");
                    }
                }
                if let Some(r) = &bot_news {
                    let text = format!(
                        "🆕 Новая версия бота: <a href=\"{}\">{}</a> (сейчас {})",
                        view::esc(&r.url),
                        view::esc(version_of(&r.tag)),
                        view::esc(VERSION)
                    );
                    let keyboard = serde_json::json!({ "inline_keyboard": [bot_buttons(&r.tag)] });
                    if let Err(e) = self.api.send(user, &text, Some(keyboard), false).await {
                        eprintln!("telegram: bot release news: {e}");
                    }
                }
                if let Some(text) = &news.issue {
                    self.reply(user, &view::esc(text)).await;
                }
            }
        }
        updates::remember(&mut seen, release.as_ref(), issue.as_ref());
        updates::remember_bot(&mut seen, bot.as_ref());
        seen.save(&self.seen_path);
    }

    async fn updates_status(&self, chat: i64) {
        if self.github.is_none() {
            return self
                .reply(
                    chat,
                    "Проверка обновлений выключена (\"updates\": false в config.json).",
                )
                .await;
        }
        let ((release, issue), bot, installed) = tokio::join!(
            self.fetch_updates(),
            self.fetch_bot_release(),
            updates::installed(&self.config.soundiya_bin)
        );
        let build = match self.state().await {
            Ok(_) => "с STATE",
            Err(e) if e.contains("STATE") => "без STATE — очередь и карточка в боте не работают",
            Err(_) => "не отвечает",
        };
        let mut text = match &installed {
            Some(i) => format!("🎧 soundiya: {} ({build})\n", view::esc(&i.name())),
            None => format!("🎧 soundiya: версия неизвестна ({build})\n"),
        };
        match &issue {
            Some(i) => {
                text += &format!(
                    "📌 Issue #{}: {}, комментариев: {}\n",
                    self.config.watch_issue,
                    if i.state == "closed" {
                        "закрыт"
                    } else {
                        "открыт"
                    },
                    i.comments
                );
            }
            None if self.config.watch_issue > 0 => text += "📌 Issue: не удалось проверить\n",
            None => {}
        }
        let mut rows = Vec::new();
        match &release {
            Some(r) if installed.as_ref().is_some_and(|i| i.is(r)) => {
                text += "✅ Это последний релиз.\n";
            }
            Some(r) => {
                let (offer, buttons) = release_offer(r);
                text += &format!("\n{offer}\n");
                rows.push(buttons);
            }
            None => text += "\nРелизы soundiya: GitHub сейчас недоступен, попробуй позже.\n",
        }
        text += &format!("\n🤖 Бот: {}", view::esc(VERSION));
        match &bot {
            Some(r) if selfupdate::newer(&r.tag, VERSION) => {
                text += &format!(
                    " → 🆕 <a href=\"{}\">{}</a>",
                    view::esc(&r.url),
                    view::esc(version_of(&r.tag))
                );
                if selfupdate::installed(&self.config.install_dir) {
                    rows.push(bot_buttons(&r.tag));
                } else {
                    text += &format!(
                        "\nКнопкой не обновить: бот запущен не из {}.",
                        view::esc(&self.config.install_dir)
                    );
                }
            }
            Some(_) => text += ", это последняя версия.",
            None => text += ". Его релизы сейчас не проверить.",
        }
        let keyboard = (!rows.is_empty()).then(|| serde_json::json!({ "inline_keyboard": rows }));
        if let Err(e) = self.api.send(chat, &text, keyboard, true).await {
            eprintln!("telegram: updates status: {e}");
        }
    }

    async fn on_update_button(
        &self,
        query: &CallbackQuery,
        chat: i64,
        message_id: i64,
        value: &str,
    ) {
        let (action, tag) = value.split_once(':').unwrap_or((value, ""));
        match action {
            "s" | "i" | "b" | "k" if !updates::valid_tag(tag) => self.answer(query, "").await,
            "k" => {
                let mut seen = Seen::load(&self.seen_path).unwrap_or_default();
                seen.bot_skipped = Some(tag.to_owned());
                seen.save(&self.seen_path);
                self.answer(query, "Не обновляю").await;
                let text = format!(
                    "Ок, бота {} не обновляю и больше не предлагаю. /updates — проверить снова.",
                    view::esc(version_of(tag))
                );
                let _ = self.api.edit(chat, message_id, &text, None).await;
            }
            "b" => self.update_bot(query, chat, message_id, tag).await,
            "s" => {
                let mut seen = Seen::load(&self.seen_path).unwrap_or_default();
                seen.skipped = Some(tag.to_owned());
                seen.save(&self.seen_path);
                self.answer(query, "Не ставлю").await;
                let text = format!(
                    "Ок, {} не ставлю и больше не предлагаю. /updates — проверить снова.",
                    view::esc(tag)
                );
                let _ = self.api.edit(chat, message_id, &text, None).await;
            }
            "i" | "r" => {
                if self.updating.swap(true, Ordering::AcqRel) {
                    return self.answer(query, "Уже выполняется, подожди").await;
                }
                let install = action == "i";
                self.answer(
                    query,
                    if install {
                        "Ставлю…"
                    } else {
                        "Откатываю…"
                    },
                )
                .await;
                let wait = if install {
                    "⏳ Скачиваю и ставлю soundiya… до 5 минут, в конце будет короткий гудок проверки звука."
                } else {
                    "⏳ Возвращаю прежнюю сборку…"
                };
                let _ = self.api.edit(chat, message_id, wait, None).await;
                if install {
                    // The autoupdater waits for a pause in the music; give it one.
                    let _ = self.command("PAUSE", "").await;
                }
                let result = match (&self.github, install) {
                    (Some(github), true) => github.install(tag, &self.config.autoupdate).await,
                    (None, true) => Err("проверка обновлений выключена".to_owned()),
                    (_, false) => updates::rollback(&self.config.autoupdate).await,
                };
                tokio::time::sleep(Duration::from_secs(5)).await;
                let (text, keyboard) = self.after_update(install, result).await;
                let _ = self.api.edit(chat, message_id, &text, keyboard).await;
                self.updating.store(false, Ordering::Release);
                self.wake.notify_one();
            }
            _ => self.answer(query, "").await,
        }
    }

    /// The bot's own update: checked here, then handed to the watchdog; the bot that runs
    /// afterwards edits this message with the outcome (`report_self_update`).
    async fn update_bot(&self, query: &CallbackQuery, chat: i64, message_id: i64, tag: &str) {
        if self.updating.swap(true, Ordering::AcqRel) {
            return self.answer(query, "Уже выполняется, подожди").await;
        }
        self.answer(query, "Обновляю…").await;
        let wait = format!(
            "⏳ Обновляю бота до {}: скачиваю, проверяю SHA-256… Бот перезапустится, музыка не прервётся.",
            view::esc(version_of(tag))
        );
        let _ = self.api.edit(chat, message_id, &wait, None).await;
        let result = match &self.github {
            Some(github) => selfupdate::start(github, &self.config, tag, chat, message_id).await,
            None => Err("проверка обновлений выключена".to_owned()),
        };
        match result {
            Ok(to) => {
                eprintln!("self-update: {VERSION} → {to}: handed to the watchdog");
                let text = format!(
                    "⏳ Ставлю {}, бот перезапускается… Напишу здесь, как только поднимется (до {}).",
                    view::esc(&to),
                    spoken_wait(self.config.update_wait)
                );
                let _ = self.api.edit(chat, message_id, &text, None).await;
                // `updating` stays set: install.sh stops this bot in a moment.
            }
            Err(e) => {
                eprintln!("self-update: {e}");
                let text = format!("❌ Бот не обновлён: {}", view::esc(&e));
                let _ = self.api.edit(chat, message_id, &text, None).await;
                self.updating.store(false, Ordering::Release);
            }
        }
    }

    /// Tells the owner who pressed the button how the bot's update went, in that message.
    pub async fn report_self_update(self: Arc<Self>, outcome: selfupdate::Outcome) {
        let (note, text) = match outcome {
            selfupdate::Outcome::Updated(note) => {
                let text = format!(
                    "✅ Бот обновлён: {} → {}",
                    view::esc(&note.from),
                    view::esc(&note.to)
                );
                (note, text)
            }
            selfupdate::Outcome::RolledBack(note, why) => {
                let tail = selfupdate::log_tail(6);
                let mut text = format!(
                    "❌ Бот не обновлён до {}: {}. Работает прежняя версия, {}.",
                    view::esc(&note.to),
                    view::esc(&why),
                    view::esc(&note.from)
                );
                if !tail.is_empty() {
                    text += &format!("\n<pre>{}</pre>", view::esc(&tail));
                }
                (note, text)
            }
        };
        eprintln!("self-update: reported to the owner");
        if !self.config.allowed(note.chat) {
            return;
        }
        if self
            .api
            .edit(note.chat, note.message, &text, None)
            .await
            .is_err()
        {
            self.reply(note.chat, &text).await;
        }
    }

    async fn after_update(
        &self,
        install: bool,
        result: Result<String, String>,
    ) -> (String, Option<serde_json::Value>) {
        let log = |t: &str| format!("<pre>{}</pre>", view::esc(t.trim()));
        let output = match &result {
            Ok(t) | Err(t) => t.clone(),
        };
        match (result.is_ok(), self.state().await) {
            (true, Ok(_)) => (
                format!("✅ Готово, бот работает полностью.\n{}", log(&output)),
                None,
            ),
            (true, Err(e)) if e.contains("STATE") && install => (
                format!(
                    "⚠️ Установлено, но в этой версии нет STATE: карточка и очередь в боте не работают.\n{}",
                    log(&output)
                ),
                Some(serde_json::json!({"inline_keyboard": [[
                    {"text": "↩️ Вернуть прежнюю сборку", "callback_data": "u:r"}
                ]]})),
            ),
            (true, Err(e)) => (
                format!(
                    "⚠️ Выполнено, но soundiya: {}\n{}",
                    view::esc(&e),
                    log(&output)
                ),
                None,
            ),
            (false, _) => (format!("❌ Не получилось.\n{}", log(&output)), None),
        }
    }
}

/// What an owner's next message is awaited as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Input {
    Rules,
    Key,
}

/// A Google API key pasted into a message ("AIza…", possibly among other words): it must not
/// become a search or the agent's rules.
fn key_in(text: &str) -> Option<&str> {
    text.split_whitespace()
        .map(|word| {
            word.trim_matches(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        })
        .find(|word| word.starts_with("AIza") && crate::ask::keys::valid_key(word))
}

/// "v0.1.20" → "0.1.20", as versions are shown.
fn version_of(tag: &str) -> &str {
    tag.strip_prefix('v').unwrap_or(tag)
}

/// "до 2 мин", "до 45 с".
fn spoken_wait(seconds: u64) -> String {
    if seconds >= 60 {
        format!("{} мин", seconds.div_ceil(60))
    } else {
        format!("{seconds} с")
    }
}

/// The buttons under a newer bot release.
fn bot_buttons(tag: &str) -> serde_json::Value {
    serde_json::json!([
        {"text": "🤖 Обновить", "callback_data": format!("u:b:{tag}")},
        {"text": "✖ Пропустить", "callback_data": format!("u:k:{tag}")},
    ])
}

/// The message about a release: whether the bot keeps working on it, and its row of buttons.
fn release_offer(release: &Release) -> (String, serde_json::Value) {
    let state = match release.has_state {
        Some(true) => "✅ В ней есть STATE: бот продолжит работать полностью.",
        Some(false) => {
            "⚠️ В ней нет STATE: после установки в боте перестанут работать карточка и очередь. Откатить можно кнопкой."
        }
        None => "❔ Не удалось проверить, есть ли в ней STATE.",
    };
    let text = format!(
        "🆕 Последний релиз soundiya: <a href=\"{}\">{}</a>\n{state}",
        view::esc(&release.url),
        view::esc(&release.tag)
    );
    let buttons = serde_json::json!([
        {"text": "🎧 Установить", "callback_data": format!("u:i:{}", release.tag)},
        {"text": "✖ Не ставить", "callback_data": format!("u:s:{}", release.tag)},
    ]);
    (text, buttons)
}

/// Waits for Telegram at startup: after boot or a router restart the network may not be up
/// yet. Only a rejected token is final.
pub async fn wait_for_telegram(api: &Api) -> Result<crate::telegram::User, String> {
    let mut backoff = 1;
    loop {
        match api.get_me().await {
            Ok(me) => return Ok(me),
            Err(e) if matches!(e.code(), Some(401 | 404)) => {
                return Err(format!("Telegram: {e} (check the token in config.json)"));
            }
            Err(e) => {
                if e.code().is_none() {
                    api.reset();
                }
                eprintln!("telegram: {e}; retrying in {backoff} s");
                tokio::time::sleep(Duration::from_secs(backoff)).await;
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
        }
    }
}

/// For `soundiya-tg check`: the bot can reach Telegram and soundiya.
pub async fn check(api: &Api, socket: &std::path::Path) -> Result<(), String> {
    let me = api
        .get_me()
        .await
        .map_err(|e: Error| format!("Telegram: {e}"))?;
    println!("Telegram: ok, bot @{}", me.username.unwrap_or_default());
    let state = soundiya::state(socket)
        .await
        .map_err(|e| format!("soundiya: {e}"))?;
    match state.current() {
        Some(t) => println!(
            "soundiya: ok, {} — {} ({} in queue)",
            t.artist,
            t.title,
            state.queue.len()
        ),
        None => println!(
            "soundiya: ok, nothing playing ({} in queue)",
            state.queue.len()
        ),
    }
    Ok(())
}

/// "ютуб Сплин", "YouTube: Сплин", "yt Сплин" → "Сплин"; "ютуб" alone → "".
fn youtube_query(text: &str) -> Option<&str> {
    let lower = text.to_lowercase();
    ["ютуб", "youtube", "yt"].iter().find_map(|word| {
        let rest = lower.strip_prefix(word)?;
        if !(rest.is_empty() || rest.starts_with([' ', ',', ':'])) {
            return None;
        }
        // The same length in the original: lower case keeps these words' byte lengths.
        Some(
            text[word.len()..]
                .trim_start_matches([' ', ',', ':'])
                .trim(),
        )
    })
}

/// soundiya's error about YouTube, for the owner.
fn youtube_problem(error: &str) -> String {
    if error == "unknown command" {
        "Эта soundiya не знает YouTube — обновите её (/updates)".to_owned()
    } else {
        format!("soundiya: {error}")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_pasted_key_is_found_and_never_searched() {
        use super::key_in;
        let key = "AIzaSyA-abcdefghijklmnopqrstuvwxyz01234";
        assert_eq!(key_in(key), Some(key));
        assert_eq!(key_in(&format!("вот ключ: «{key}».")), Some(key));
        assert_eq!(key_in(&format!("/start {key}")), Some(key));
        for text in [
            "Сплин Выхода нет",
            "AIza",
            "AIzaSy-short",
            "https://soundcloud.com/a/b",
        ] {
            assert_eq!(key_in(text), None, "{text}");
        }
    }

    #[test]
    fn youtube_is_searched_from_the_chat_by_its_name() {
        use super::youtube_query;
        assert_eq!(youtube_query("ютуб Сплин"), Some("Сплин"));
        assert_eq!(
            youtube_query("Ютуб, Кино группа крови"),
            Some("Кино группа крови")
        );
        assert_eq!(youtube_query("YouTube: lofi"), Some("lofi"));
        assert_eq!(youtube_query("yt daft punk"), Some("daft punk"));
        assert_eq!(youtube_query("ютуб"), Some(""));
        assert_eq!(youtube_query("ютубер года"), None);
        assert_eq!(youtube_query("Сплин"), None);
        assert_eq!(
            super::youtube_problem("unknown command"),
            "Эта soundiya не знает YouTube — обновите её (/updates)"
        );
    }

    /// soundiya's `QUESTIONS` answers as it writes them (keys in its order), old and new.
    #[test]
    fn soundiyas_questions_are_read_with_the_conversation() {
        let old: super::QuestionsReply =
            serde_json::from_str(r#"{"questions":["сколько до Луны"],"warm":false}"#).unwrap();
        assert_eq!(old.questions, ["сколько до Луны"]);
        assert!(old.talk.is_empty() && !old.warm && !old.warm_talk);
        let new: super::QuestionsReply = serde_json::from_str(
            r#"{"questions":[],"talk":[{"kind":"start","text":""},{"kind":"say","text":"а почему?"}],"warm":true,"warm_talk":true}"#,
        )
        .unwrap();
        assert!(new.warm && new.warm_talk && new.questions.is_empty());
        let talk: Vec<_> = new
            .talk
            .iter()
            .map(|t| (crate::ask::TalkKind::parse(&t.kind), t.text.as_str()))
            .collect();
        assert_eq!(
            talk,
            [
                (Some(crate::ask::TalkKind::Start), ""),
                (Some(crate::ask::TalkKind::Say), "а почему?")
            ]
        );
    }

    use super::recipients;

    #[test]
    fn the_one_who_started_the_queue_hears_it_owners_see_it_quietly() {
        // By voice: owners, with sound.
        assert_eq!(recipients(&[1, 2], None, None, &[]), (vec![1, 2], vec![]));
        // A listener's search: the listener with sound, owners quietly.
        assert_eq!(recipients(&[1], Some(9), None, &[]), (vec![9], vec![1]));
        // The owner's own search: only the owner, with sound.
        assert_eq!(recipients(&[1], Some(1), None, &[]), (vec![1], vec![]));
        // Someone else switched the track in the listener's queue: both hear it.
        assert_eq!(
            recipients(&[1], Some(9), Some(8), &[]),
            (vec![9, 8], vec![1])
        );
        assert_eq!(
            recipients(&[1], Some(9), Some(1), &[]),
            (vec![9, 1], vec![])
        );
        // /notify off: no card for tracks others started...
        assert_eq!(recipients(&[1], Some(9), None, &[1, 9]), (vec![], vec![]));
        // ...but the one who just searched or switched gets it, silently.
        assert_eq!(recipients(&[1], Some(1), Some(1), &[1]), (vec![], vec![1]));
        assert_eq!(
            recipients(&[1], Some(9), Some(9), &[9]),
            (vec![], vec![1, 9])
        );
    }
}
