//! "Алиса, узнай …": soundiya hands the question over (`QUESTIONS`), Gemini answers and the
//! speaker says it — in a Gemini voice that plays while it is generated (`VOICESTREAM`), or in
//! Alice's own voice (`SAY`). Keys rotate through `keys::Pool`; a follow-up question within a
//! few minutes carries the previous exchanges.
pub mod clock;
pub mod gemini;
pub mod keys;

use gemini::{Failure, Live, Turn};
use keys::{Empty, Limit, Pool};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    sync::mpsc,
};

/// Alice's own voice: a text answer, read out with `SAY`.
pub const ALICE: &str = "alice";
pub const DEFAULT_VOICE: &str = "ru-ru-podcaster-1";
/// Live models in the order they are tried; each has its own free limit.
pub const LIVE_MODELS: &[&str] = &[
    "gemini-4-live",
    "gemini-3.8-live",
    "gemini-3.1-flash-live-preview",
];
/// Text models for Alice's voice: the quick one first (its short answers suit her), the
/// stronger one when it is out.
pub const TEXT_MODELS: &[&str] = &["gemini-3.5-flash-lite", "gemini-3.8-flash"];
/// A text answer still missing after this long: the next candidate is asked as well, and
/// whichever answers first is taken.
const HEDGE_AFTER: Duration = Duration::from_secs(3);
/// `SAY` reads at most this much.
const SAY_MAX: usize = 300;
/// Earlier exchanges count for a follow-up this long, at most this many.
const HISTORY_FOR: Duration = Duration::from_secs(5 * 60);
const HISTORY_MAX: usize = 4;
/// A session opened on a warm-up hint waits this long for its question.
const WARM_FOR: Duration = Duration::from_secs(12);
/// Network trouble is tried again this many times per answer, then given up.
const PASSING_TRIES: usize = 2;
/// No other candidate is tried once an answer has taken this long: silence that long is
/// already more than anyone waits for.
const GIVE_UP: Duration = Duration::from_secs(15);
/// How long the speaker may still be busy with something else before an answer gives up.
const SPEAKER_WAIT: Duration = Duration::from_secs(4);
/// soundiya refuses a stream at once, on its first line; one still taken after this long
/// was accepted, and what was sent need not be kept for a second try.
const ACCEPTED_AFTER: Duration = Duration::from_millis(500);
/// soundiya answers a stream once it has played what it still holds (a few seconds of speech
/// and the card's buffer); its answer is waited for this long after the last words were sent.
const PLAYED_WITHIN: Duration = Duration::from_secs(40);
/// The agent of the conversations, until the owner names it otherwise (`/askname`).
pub const DEFAULT_NAME: &str = "Витя";
pub const DEFAULT_TALK_VOICE: &str = "ru-ru-concierge-1";
/// Conversation lengths the owner may choose, minutes; 0 is no limit.
pub const TALK_MINUTES: &[u16] = &[5, 10, 15, 20, 30, 60, 120, 0];
/// The owner's own rules for the agent, at most this long.
pub const MAX_RULES_CHARS: usize = 1000;
/// A key and model that refused Google Search are asked without it for this long.
const NO_SEARCH_FOR: Duration = Duration::from_secs(6 * 3600);

/// soundiya's own topics left to Alice (`DEFAULT_SKIP` in its asks.rs), for when some of
/// them go to Gemini after all.
const ALICE_TOPICS: &[&str] = &[
    "погод",
    "курс доллар",
    "курс евро",
    "курс рубл",
    "курс валют",
    "курс биткоин",
    "курс крипт",
    "пробк",
    "новост",
    "таймер",
    "будильник",
    "напомин",
    "что игра",
    "что за песн",
    "какая песн",
    "кто поет",
    "как называется песн",
    "как называется трек",
];

/// A topic that needs fresh data from the internet: Gemini takes it when it may search Google.
fn fresh_topic(entry: &str) -> bool {
    ["погод", "курс", "пробк", "новост"]
        .iter()
        .any(|start| entry.starts_with(start))
}

/// A character of the agent: how it talks, on top of the rules that always hold.
pub struct Character {
    pub id: &'static str,
    pub name: &'static str,
    /// The name when the agent is a she ("Добрая подруга").
    her_name: &'static str,
    pub note: &'static str,
    manner: &'static str,
    her_manner: &'static str,
}

impl Character {
    /// The character's name for an agent of this gender.
    pub fn title(&self, she: bool) -> &'static str {
        if she { self.her_name } else { self.name }
    }
    fn manner(&self, she: bool) -> &'static str {
        if she { self.her_manner } else { self.manner }
    }
}

pub const CHARACTERS: &[Character] = &[
    Character {
        id: "friend",
        name: "Добрый друг",
        her_name: "Добрая подруга",
        note: "тепло, просто, иногда спрашивает сам",
        manner: "Ты добрый, весёлый и любознательный, говоришь живо и просто, как друг.",
        her_manner: "Ты добрая, весёлая и любознательная, говоришь живо и просто, как подруга.",
    },
    Character {
        id: "scientist",
        name: "Почемучка-учёный",
        her_name: "Почемучка-исследовательница",
        note: "факты, опыты, «а знаешь почему…»",
        manner: "Ты увлечённый учёный-почемучка: объясняешь, как устроен мир, через понятные \
                 сравнения и простые опыты, которые можно сделать дома безопасно, и иногда \
                 добавляешь интересный факт: «а знаешь, почему…».",
        her_manner: "Ты увлечённая исследовательница-почемучка: объясняешь, как устроен мир, \
                     через понятные сравнения и простые опыты, которые можно сделать дома \
                     безопасно, и иногда добавляешь интересный факт: «а знаешь, почему…».",
    },
    Character {
        id: "storyteller",
        name: "Сказочник",
        her_name: "Сказочница",
        note: "отвечает маленькими историями",
        manner: "Ты сказочник: охотно отвечаешь маленькой историей на три–пять предложений или \
                 сравнением с героями сказок, но суть ответа всегда правдивая.",
        her_manner: "Ты сказочница: охотно отвечаешь маленькой историей на три–пять предложений \
                     или сравнением с героями сказок, но суть ответа всегда правдивая.",
    },
    Character {
        id: "joker",
        name: "Весельчак",
        her_name: "Хохотушка",
        note: "шутки, загадки, игры в слова",
        manner: "Ты весельчак: шутишь по-доброму, любишь загадки и игры в слова и иногда \
                 предлагаешь поиграть.",
        her_manner: "Ты хохотушка: шутишь по-доброму, любишь загадки и игры в слова и иногда \
                     предлагаешь поиграть.",
    },
    Character {
        id: "calm",
        name: "Спокойный",
        her_name: "Спокойная",
        note: "тихо и медленно, перед сном",
        manner: "Ты спокойный и ласковый: говоришь неторопливо и мягко, без восклицаний, \
                 как перед сном, и не задаёшь много вопросов.",
        her_manner: "Ты спокойная и ласковая: говоришь неторопливо и мягко, без восклицаний, \
                     как перед сном, и не задаёшь много вопросов.",
    },
];
pub const DEFAULT_CHARACTER: &str = "friend";

/// The agent's character by id; the default one for an unknown id.
pub fn character(id: &str) -> &'static Character {
    CHARACTERS
        .iter()
        .find(|c| c.id == id)
        .unwrap_or(&CHARACTERS[0])
}

/// The owner's text → the rules as kept: control characters out (line breaks stay), blank
/// lines dropped, cut to `MAX_RULES_CHARS`.
pub fn clean_rules(text: &str) -> String {
    let lines: Vec<String> = text
        .lines()
        .map(|line| {
            line.chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|line| !line.is_empty())
        .collect();
    lines.join("\n").chars().take(MAX_RULES_CHARS).collect()
}

/// "до 30 мин", "до 1 ч", "без ограничения".
pub fn talk_length(minutes: u16) -> String {
    match minutes {
        0 => "без ограничения".to_owned(),
        m if m % 60 == 0 => format!("до {} ч", m / 60),
        m => format!("до {m} мин"),
    }
}
const DEFAULT_TALK_MINUTES: u16 = 10;
/// Children's ages for child mode.
pub const CHILD_AGES: std::ops::RangeInclusive<u8> = 3..=12;
/// A conversation keeps its exchanges this long after the last one, at most this many.
const TALK_GAP: Duration = Duration::from_secs(10 * 60);
const TALK_HISTORY_MAX: usize = 12;

/// One voice of the menu.
pub struct Voice {
    pub id: &'static str,
    pub name: &'static str,
    pub note: &'static str,
}

/// Gemini 4's Russian voices first, then classic ones every Live model knows.
pub const VOICES: &[Voice] = &[
    Voice {
        id: "ru-ru-podcaster-1",
        name: "Ведущая",
        note: "русский, женский, тёплый",
    },
    Voice {
        id: "ru-ru-concierge-1",
        name: "Консьерж",
        note: "русский, мужской, спокойный",
    },
    Voice {
        id: "Kore",
        name: "Kore",
        note: "женский, твёрдый",
    },
    Voice {
        id: "Aoede",
        name: "Aoede",
        note: "женский, лёгкий",
    },
    Voice {
        id: "Leda",
        name: "Leda",
        note: "женский, юный",
    },
    Voice {
        id: "Sulafat",
        name: "Sulafat",
        note: "женский, тёплый",
    },
    Voice {
        id: "Charon",
        name: "Charon",
        note: "мужской, деловой",
    },
    Voice {
        id: "Puck",
        name: "Puck",
        note: "мужской, бодрый",
    },
    Voice {
        id: "Orus",
        name: "Orus",
        note: "мужской, твёрдый",
    },
    Voice {
        id: "Fenrir",
        name: "Fenrir",
        note: "мужской, энергичный",
    },
];

pub fn voice_name(id: &str) -> String {
    if id == ALICE {
        return "Алиса".into();
    }
    VOICES
        .iter()
        .find(|v| v.id == id)
        .map_or_else(|| id.to_owned(), |v| v.name.to_owned())
}

/// The voice `model` can use: Gemini 4's library voices become a close classic one on older
/// models, which would otherwise quietly use their own default.
fn voice_for(model: &str, voice: &str) -> String {
    if gemini::knows_library_voices(model) || !voice.contains('-') {
        voice.to_owned()
    } else if voice.contains("concierge") {
        "Charon".into()
    } else {
        "Sulafat".into()
    }
}

/// The owner's choices (`/admin`, `/askskip`), kept in access.json.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub on: bool,
    /// `alice`, or a Gemini voice.
    #[serde(default = "default_voice")]
    pub voice: String,
    /// Question and answer also go to the owners in Telegram.
    #[serde(default)]
    pub copy: bool,
    /// Topics left to Alice; soundiya's own list when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip: Option<Vec<String>>,
    /// "Алиса, позови Витю": conversations with an agent that listens again after each answer.
    #[serde(default)]
    pub talk: bool,
    /// The agent's name, as it is called.
    #[serde(default = "default_name")]
    pub name: String,
    /// The agent is a she: it speaks of itself in the feminine, and so do its characters.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub she: bool,
    /// The agent's voice: a Gemini voice (listening again needs a spoken answer).
    #[serde(default = "default_talk_voice")]
    pub talk_voice: String,
    /// Child mode: the child's age, or 0 when it is off.
    #[serde(default)]
    pub child_age: u8,
    /// A conversation lasts this many minutes at most, then the agent says goodbye; 0: no limit.
    #[serde(default = "default_talk_minutes")]
    pub talk_minutes: u16,
    /// The agent's character (`CHARACTERS`).
    #[serde(default = "default_character")]
    pub character: String,
    /// The owner's own rules, added to the agent's instructions.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rules: String,
    /// Weather, rates, traffic and news go to Gemini too, and it may search Google (in "узнай"
    /// and in conversations).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub search: bool,
}

fn default_voice() -> String {
    DEFAULT_VOICE.to_owned()
}
fn default_name() -> String {
    DEFAULT_NAME.to_owned()
}
fn default_talk_voice() -> String {
    DEFAULT_TALK_VOICE.to_owned()
}
fn default_talk_minutes() -> u16 {
    DEFAULT_TALK_MINUTES
}
fn default_character() -> String {
    DEFAULT_CHARACTER.to_owned()
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            on: false,
            voice: default_voice(),
            copy: false,
            skip: None,
            talk: false,
            name: default_name(),
            she: false,
            talk_voice: default_talk_voice(),
            child_age: 0,
            talk_minutes: default_talk_minutes(),
            character: default_character(),
            rules: String::new(),
            search: false,
        }
    }
}

/// `/askname` text → the agent's name: one word of letters (2–20), first letter capital.
pub fn agent_name(text: &str) -> Option<String> {
    let name = text.trim();
    let letters = name.chars().count();
    if !(2..=20).contains(&letters) || !name.chars().all(char::is_alphabetic) {
        return None;
    }
    let mut chars = name.chars();
    let first: String = chars.next()?.to_uppercase().collect();
    Some(first + &chars.as_str().to_lowercase())
}

/// "5 лет", "3 года", "1 год".
pub fn years(n: u8) -> String {
    let word = match (n % 10, n % 100) {
        (_, 11..=14) => "лет",
        (1, _) => "год",
        (2..=4, _) => "года",
        _ => "лет",
    };
    format!("{n} {word}")
}

/// The name after «с»: "Витя" → "Витей", "Маша" → "Машей", "Нина" → "Ниной", "Олег" → "Олегом".
pub fn instrumental(name: &str) -> String {
    decline(name, ["ей", "ой", "ей", "ем", "ем", "ом"])
}

/// The name after «позови»: "Витя" → "Витю", "Маша" → "Машу", "Олег" → "Олега".
pub fn accusative(name: &str) -> String {
    decline(name, ["ю", "у", "у", "я", "я", "а"])
}

/// Replaces the ending of a name: after -я, -а (hushing before it), -а, -й, -ь, a consonant.
fn decline(name: &str, endings: [&str; 6]) -> String {
    let mut chars: Vec<char> = name.chars().collect();
    let Some(&last) = chars.last() else {
        return String::new();
    };
    let before = chars.len().checked_sub(2).map(|i| chars[i]);
    let hushing = before.is_some_and(|c| "жшчщцЖШЧЩЦ".contains(c));
    let (drop, ending) = match last {
        'я' => (true, endings[0]),
        'а' if hushing => (true, endings[2]),
        'а' => (true, endings[1]),
        'й' => (true, endings[3]),
        'ь' => (true, endings[4]),
        c if "бвгджзклмнпрстфхцчшщ".contains(c) => (false, endings[5]),
        _ => return name.to_owned(),
    };
    if drop {
        chars.pop();
    }
    chars.into_iter().collect::<String>() + ending
}

impl Settings {
    /// soundiya hands phrases over while either "узнай" or conversations are on.
    pub fn listens(&self) -> bool {
        self.on || self.talk
    }

    /// What the agent is told before anything is said: `talk_instructions` for these settings.
    pub fn agent_instructions(&self) -> String {
        talk_instructions(
            &self.name,
            self.she,
            self.child_age,
            &self.character,
            &self.rules,
            self.search,
        )
    }

    /// The agent's voice, a Gemini one whatever was stored.
    pub fn agent_voice(&self) -> &str {
        if VOICES.iter().any(|v| v.id == self.talk_voice) {
            &self.talk_voice
        } else {
            DEFAULT_TALK_VOICE
        }
    }

    /// `QUESTIONS`' argument after the wait: the agent's name while conversations are on,
    /// `ask=0` when only they are, then the topics.
    pub fn questions_argument(&self, wait_ms: u64) -> String {
        let mut argument = wait_ms.to_string();
        if self.talk
            && let Some(name) = agent_name(&self.name)
        {
            argument += &format!(" chat={name}");
        }
        if !self.on {
            argument += " ask=0";
        }
        argument + " " + &self.skip_argument()
    }

    /// The topics Alice keeps: `None` for soundiya's own list. With search on, the ones that
    /// need fresh data go to Gemini.
    pub fn alice_topics(&self) -> Option<Vec<String>> {
        let keep = |entry: &str| (!self.search || !fresh_topic(entry)).then(|| entry.to_owned());
        match &self.skip {
            None if !self.search => None,
            None => Some(ALICE_TOPICS.iter().filter_map(|e| keep(e)).collect()),
            Some(list) => Some(list.iter().filter_map(|e| keep(e)).collect()),
        }
    }

    /// `QUESTIONS`' topic argument: `*` for soundiya's list, `-` for none, or the entries.
    pub fn skip_argument(&self) -> String {
        match &self.alice_topics() {
            None => "*".into(),
            Some(list) if list.is_empty() => "-".into(),
            Some(list) => {
                let mut out = String::new();
                for entry in list {
                    if out.chars().count() + entry.chars().count() + 1 > 250 {
                        break;
                    }
                    if !out.is_empty() {
                        out.push(',');
                    }
                    out.push_str(entry);
                }
                out
            }
        }
    }
}

/// `/askskip` text → the topic list: `*` for soundiya's own, `-` for none, else entries
/// separated by commas (lower case, letters, digits and spaces; at most 40 of 40 characters).
pub fn parse_skip(text: &str) -> Option<Option<Vec<String>>> {
    match text.trim() {
        "" => None,
        "*" => Some(None),
        "-" => Some(Some(Vec::new())),
        list => {
            let entries: Vec<String> = list
                .split(',')
                .map(|e| {
                    let plain: String = e
                        .to_lowercase()
                        .replace('ё', "е")
                        .chars()
                        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
                        .collect();
                    plain
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(40)
                        .collect::<String>()
                })
                .filter(|e| !e.is_empty())
                .take(40)
                .collect();
            (!entries.is_empty()).then_some(Some(entries))
        }
    }
}

/// How an answer went.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// Said in a Gemini voice; what was said, as Google transcribed it.
    Spoken { words: String, model: String },
    /// A text answer for Alice to read (`SAY`).
    Text { text: String, model: String },
    /// No answer: what Alice should say instead, and why.
    Failed { say: String, why: Why },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Why {
    NoKeys,
    /// Every key is at a limit; the soonest one ends then.
    Limits(u64),
    /// No key is accepted.
    Refused,
    /// Google refused the question itself.
    Question,
    Trouble(String),
    Speaker(String),
}

/// What the owner should hear about, and how often.
impl Why {
    pub fn alert(&self) -> Option<(&'static str, Duration)> {
        match self {
            Why::NoKeys => Some(("nokeys", Duration::from_secs(6 * 3600))),
            Why::Refused => Some(("refused", Duration::from_secs(6 * 3600))),
            Why::Limits(_) => Some(("limits", Duration::from_secs(12 * 3600))),
            _ => None,
        }
    }
}

pub struct Endpoints {
    pub api: String,
    pub live: String,
    pub live_models: Vec<String>,
    pub text_models: Vec<String>,
}

struct Warm {
    at: Instant,
    voice: String,
    /// The instructions the session was opened with: it serves only questions with the same.
    system: String,
    task: tokio::task::JoinHandle<Option<(String, Live)>>,
}

/// A phrase of a conversation, as soundiya hands it over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TalkKind {
    /// The agent was called; the text is a question said with the call, or "".
    Start,
    Say,
    /// The conversation ends.
    Bye,
}
impl TalkKind {
    pub fn parse(kind: &str) -> Option<Self> {
        match kind {
            "start" => Some(TalkKind::Start),
            "say" => Some(TalkKind::Say),
            "bye" => Some(TalkKind::Bye),
            _ => None,
        }
    }
}

/// The conversation going on: when it started and what was said.
struct Conversation {
    started: Instant,
    last: Instant,
    turns: Vec<Turn>,
}

pub struct Asker {
    http: reqwest::Client,
    endpoints: Endpoints,
    socket: PathBuf,
    pub pool: Pool,
    history: Mutex<Vec<(Instant, Turn)>>,
    warm: Mutex<Option<Warm>>,
    talk: Mutex<Option<Conversation>>,
    /// Key and model pairs that refused Google Search, and since when.
    no_search: Mutex<HashMap<(String, String), Instant>>,
    /// The last answer with search on: whether it was asked with Google Search.
    searched: Mutex<Option<bool>>,
}

/// A failure that Google Search may be behind: a request with it refused as a limit or as an
/// unavailable model. Google words a refused search like any other limit ("You exceeded your
/// current quota"), so only the same request without it tells the two apart.
fn may_be_the_search(failure: &Failure) -> bool {
    matches!(failure, Failure::Model(_) | Failure::Limit { .. })
}

/// Said by a Gemini voice: these words would wake the station in the middle of the answer.
const NO_WAKE_WORDS: &str = "Никогда не произноси слова «Алиса» и «Яндекс»: они будят колонку.";

/// `system` without the times of day in it ("09:41"). The instructions name the current time,
/// and a session opened early, a minute before the question came, still suits the question.
fn without_clock(system: &str) -> Vec<u8> {
    let bytes = system.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if let &[h1, h2, b':', m1, m2, ..] = &bytes[i..]
            && [h1, h2, m1, m2].iter().all(u8::is_ascii_digit)
        {
            i += 5;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// What a model that may search Google is told about fresh data. It is said with search on even
/// when a key refused the search: the model then has no search and says it does not know.
const SEARCH_RULE: &str = "Свежие данные — погоду, курсы, новости, пробки, расписания, цены — \
     ищи в Google и отвечай по найденному, своими словами, без ссылок и названий сайтов. Если \
     нужно место, а его не назвали, попроси назвать город. Если поиска нет или ничего не нашлось, \
     честно скажи, что не знаешь, и не выдумывай.";

/// The instructions that go with each question; `search`: the owner lets Gemini search Google.
fn instructions(for_alice: bool, search: bool) -> String {
    let date = clock::spoken_date(clock::now(), clock::local_offset());
    let tail = if for_alice {
        " Весь ответ — не длиннее 250 символов.".to_owned()
    } else {
        format!(" {NO_WAKE_WORDS}")
    };
    let fresh = if search {
        SEARCH_RULE
    } else {
        "Если для ответа нужны свежие данные из интернета (новости, цены, курсы, погода, \
         расписания), честно скажи, что не знаешь, и не выдумывай."
    };
    format!(
        "Ты — голосовой помощник умной колонки, тебя спрашивают голосом дома. Отвечай по-русски, \
         коротко и по делу: одно–два коротких предложения, примерно до тридцати слов; подробнее — \
         только если об этом просят. Без вступлений и без повтора вопроса. Ответ будет озвучен: \
         без списков, разметки, эмодзи и ссылок; числа, даты и единицы пиши так, как их \
         естественно произносят. {fresh} Сейчас у пользователя {date}.{tail}"
    )
}

/// The agent's instructions: its name and character, short answers, the rules that always
/// hold, in child mode the child's age and what to keep away from, then the owner's own rules
/// (which do not override the rest).
fn talk_instructions(
    name: &str,
    she: bool,
    child_age: u8,
    character_id: &str,
    rules: &str,
    search: bool,
) -> String {
    let date = clock::spoken_date(clock::now(), clock::local_offset());
    let manner = character(character_id).manner(she);
    let fresh = if search {
        format!("Если чего-то не знаешь, честно скажи об этом. {SEARCH_RULE}")
    } else {
        "Если чего-то не знаешь или нужны свежие данные из интернета, честно скажи об этом.".into()
    };
    let (who, gender) = if she {
        (
            "собеседница",
            "о себе говори в женском роде: «я рада», «я поняла»",
        )
    } else {
        (
            "собеседник",
            "о себе говори в мужском роде: «я рад», «я понял»",
        )
    };
    let mut text = format!(
        "Тебя зовут {name}; {gender}. Ты {who} в умной колонке, с тобой разговаривают голосом \
         дома. {manner} Говори по-русски. Отвечай коротко: одно–три коротких предложения; длиннее — \
         только если просят рассказать подробнее, сказку или историю. Иногда, не каждый раз, \
         заканчивай коротким встречным вопросом, чтобы разговор продолжался. Ответ будет \
         озвучен: без списков, разметки, эмодзи и ссылок; числа произноси словами. \
         {NO_WAKE_WORDS} {fresh} В квадратных скобках приходят пометки для тебя, а не слова собеседника. \
         Сейчас у собеседника {date}."
    );
    if child_age > 0 {
        text += &format!(
            " Твоему собеседнику {}: это ребёнок. Объясняй очень просто, понятными ему словами и \
             на примерах из его жизни. Будь {}, радуйся его вопросам. Не \
             рассказывай страшного и жестокого и не пугай. Если вопрос про взрослые или опасные \
             вещи — насилие, интимное, лекарства, огонь, электричество, опасные опыты, — мягко \
             скажи, что об этом лучше спросить маму или папу. Не спрашивай имя, фамилию, адрес, \
             телефон и другие личные данные и ничего не предлагай купить.",
            years(child_age),
            if she {
                "тёплой и терпеливой"
            } else {
                "тёплым и терпеливым"
            }
        );
    }
    let rules = clean_rules(rules);
    if !rules.is_empty() {
        text += &format!(
            "\nПравила от родителей — выполняй их, если они не противоречат всему, что сказано \
             выше:\n{rules}"
        );
    }
    text
}

/// What the agent is told for a phrase of the conversation; `ending`: its answer is the last.
fn talk_question(kind: TalkKind, said: &str, ending: bool) -> String {
    let mut question = match kind {
        TalkKind::Start if said.is_empty() => {
            "[Тебя только что позвали поговорить. Поздоровайся, назови себя и коротко спроси, о чём \
             поговорим.]"
                .to_owned()
        }
        TalkKind::Bye => {
            format!("{said}\n[Собеседник прощается. Попрощайся одной короткой тёплой фразой.]")
        }
        TalkKind::Start | TalkKind::Say => said.to_owned(),
    };
    if ending && kind != TalkKind::Bye {
        question += "\n[Время разговора вышло. Коротко ответь и тепло попрощайся: скажи, что \
                     поговорить можно будет позже.]";
    }
    question
}

/// Text for Alice: no markup, one line, at most `SAY_MAX` characters, cut at a sentence end
/// when possible.
pub fn sayable(text: &str) -> String {
    let plain: String = text
        .chars()
        .map(|c| {
            if matches!(c, '*' | '_' | '#' | '`' | '>' | '|' | '~') || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect();
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    if plain.chars().count() <= SAY_MAX {
        return plain;
    }
    let head: String = plain.chars().take(SAY_MAX).collect();
    if let Some(end) = head.rfind(['.', '!', '?']).filter(|&i| i > SAY_MAX / 3) {
        return head[..=end].to_owned();
    }
    let head: String = plain.chars().take(SAY_MAX - 1).collect();
    match head.rfind(' ') {
        Some(space) => format!("{}…", &head[..space]),
        None => format!("{head}…"),
    }
}

/// What Alice says when there is no answer.
fn failure_text(why: &Why) -> String {
    match why {
        Why::NoKeys => {
            "Ключ Gemini не добавлен. Как добавить — в боте, в разделе управления.".into()
        }
        Why::Limits(until) => format!(
            "Лимит Gemini пока исчерпан, он восстановится в {}.",
            clock::local_clock(*until, clock::local_offset())
        ),
        Why::Refused => "Gemini не принимает ключи. Проверьте их в боте.".into(),
        Why::Question => "На это Gemini отвечать не стал.".into(),
        Why::Trouble(_) => "Gemini сейчас не отвечает, попробуйте ещё раз.".into(),
        Why::Speaker(_) => "Не получилось воспроизвести ответ.".into(),
    }
}

impl Asker {
    pub fn new(
        endpoints: Endpoints,
        socket: PathBuf,
        keys_path: PathBuf,
        limits_path: PathBuf,
    ) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(6))
            .user_agent(format!("soundiya-tg/{}", crate::VERSION))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Asker {
            http,
            endpoints,
            socket,
            pool: Pool::new(keys_path, limits_path),
            history: Mutex::default(),
            warm: Mutex::default(),
            talk: Mutex::default(),
            no_search: Mutex::default(),
            searched: Mutex::default(),
        })
    }

    /// Is Google Search asked for with this key and model, when the owner wants it?
    fn may_search(&self, key: &str, model: &str) -> bool {
        let mut refused = self.no_search.lock().unwrap();
        refused.retain(|_, since| since.elapsed() < NO_SEARCH_FOR);
        !refused.contains_key(&(key.to_owned(), model.to_owned()))
    }

    /// A request with Google Search failed in a way the search may be behind: the same key and
    /// model are asked again at once without it.
    fn suspect_search(&self, key: &str, model: &str, failure: &Failure) {
        eprintln!(
            "ask: {model} {} with Google Search: {}; asking without it",
            keys::mask(key),
            failure.detail()
        );
    }

    /// A key and model answered without Google Search what they refused with it: asked
    /// without it for a while.
    fn refuse_search(&self, key: &str, model: &str) {
        eprintln!(
            "ask: {model} {}: no Google Search here, asked without it for {} h",
            keys::mask(key),
            NO_SEARCH_FOR.as_secs() / 3600
        );
        self.no_search
            .lock()
            .unwrap()
            .insert((key.to_owned(), model.to_owned()), Instant::now());
    }

    /// Whether the last answer with search on was asked with Google Search; `None` before one.
    pub fn search_works(&self) -> Option<bool> {
        *self.searched.lock().unwrap()
    }

    fn recent(&self) -> Vec<Turn> {
        let mut history = self.history.lock().unwrap();
        history.retain(|(at, _)| at.elapsed() < HISTORY_FOR);
        history.iter().map(|(_, turn)| turn.clone()).collect()
    }

    fn remember(&self, question: &str, answer: &str) {
        let mut history = self.history.lock().unwrap();
        history.push((
            Instant::now(),
            Turn {
                question: question.to_owned(),
                answer: answer.trim().to_owned(),
            },
        ));
        let excess = history.len().saturating_sub(HISTORY_MAX);
        history.drain(..excess);
    }

    /// Records what a failure means for the key; true when another key is worth a try.
    fn note(&self, key: &str, model: &str, failure: &Failure) -> bool {
        let now = clock::now();
        eprintln!("ask: {model} {}: {}", keys::mask(key), failure.detail());
        match failure {
            Failure::Limit { limit, retry, .. } => {
                let until = match limit {
                    Limit::Day => clock::next_pacific_midnight(now),
                    Limit::Minute => now + retry.map_or(60, |r| r.as_secs().max(1)),
                    _ => now + retry.map_or(300, |r| r.as_secs().max(1)),
                };
                self.pool.pause(key, Some(model), *limit, until);
                true
            }
            Failure::Key { limit, .. } => {
                let until = if *limit == Limit::Invalid {
                    u64::MAX
                } else {
                    now + 6 * 3600
                };
                self.pool.pause(key, None, *limit, until);
                true
            }
            Failure::Model(_) => {
                self.pool
                    .pause(key, Some(model), Limit::Model, now + 6 * 3600);
                true
            }
            Failure::Passing(_) => true,
            Failure::Refused(_) => false,
        }
    }

    fn empty_why(&self, models: &[String]) -> Why {
        let names: Vec<&str> = models.iter().map(String::as_str).collect();
        match self.pool.why_empty(&names) {
            Empty::NoKeys => Why::NoKeys,
            Empty::Limits(until) => Why::Limits(until),
            Empty::Refused => Why::Refused,
            Empty::Unavailable => Why::Trouble("модели Gemini недоступны с этими ключами".into()),
        }
    }

    /// "узнай" is being said (`talk` false), or a phrase of the conversation is coming: open a
    /// Live session for it now.
    pub fn warm(self: &Arc<Self>, settings: &Settings, talk: bool) {
        let (voice, system) = if talk {
            if !settings.talk {
                return;
            }
            (
                settings.agent_voice().to_owned(),
                settings.agent_instructions(),
            )
        } else {
            if !settings.on || settings.voice == ALICE {
                return;
            }
            (settings.voice.clone(), instructions(false, settings.search))
        };
        let mut warm = self.warm.lock().unwrap();
        if warm
            .as_ref()
            .is_some_and(|w| w.at.elapsed() < WARM_FOR && w.system == system && w.voice == voice)
        {
            return;
        }
        let Some((model, key)) = self.endpoints.live_models.iter().find_map(|m| {
            self.pool
                .keys_for(m)
                .into_iter()
                .next()
                .map(|k| (m.clone(), k))
        }) else {
            return;
        };
        eprintln!(
            "ask: {} is coming: opening {model} {} early",
            if talk {
                "a phrase of the conversation"
            } else {
                "a question"
            },
            keys::mask(&key)
        );
        let search = settings.search && self.may_search(&key, &model);
        let (me, session_voice, session_system) = (self.clone(), voice.clone(), system.clone());
        let task = tokio::spawn(async move {
            let opening = Instant::now();
            let system = session_system;
            let model_voice = voice_for(&model, &session_voice);
            match Live::open(
                &me.http,
                &me.endpoints.live,
                &key,
                &model,
                &model_voice,
                &system,
                search,
            )
            .await
            {
                Ok(live) => {
                    eprintln!(
                        "ask: the early session is ready in {} ms",
                        opening.elapsed().as_millis()
                    );
                    Some((key, live))
                }
                Err(failure) => {
                    // The question itself finds out whether the search was behind it.
                    if search && may_be_the_search(&failure) {
                        eprintln!(
                            "ask: {model} {} with Google Search: {}",
                            keys::mask(&key),
                            failure.detail()
                        );
                    } else {
                        me.note(&key, &model, &failure);
                    }
                    None
                }
            }
        });
        if let Some(old) = warm.replace(Warm {
            at: Instant::now(),
            voice,
            system,
            task,
        }) {
            old.task.abort();
        }
    }

    /// The session opened early, when it suits a question in `voice` with `system`.
    async fn take_warm(&self, voice: &str, system: &str) -> Option<(String, Live)> {
        let Some(warm) = self.warm.lock().unwrap().take() else {
            eprintln!("ask: no early session for this question");
            return None;
        };
        if warm.at.elapsed() > WARM_FOR
            || warm.voice != voice
            || without_clock(&warm.system) != without_clock(system)
        {
            eprintln!("ask: the early session is stale, opening another");
            warm.task.abort();
            return None;
        }
        let live = warm.task.await.ok().flatten();
        if live.is_none() {
            eprintln!("ask: the early session failed, opening another");
        }
        live
    }

    /// Answers `question` as `settings` say; `volume` is the owner's voice loudness, percent.
    pub async fn answer(&self, question: &str, settings: &Settings, volume: u16) -> Outcome {
        let started = Instant::now();
        let outcome = if settings.voice == ALICE {
            self.answer_in_text(question, settings.search).await
        } else {
            let system = instructions(false, settings.search);
            let warm = self.take_warm(&settings.voice, &system).await;
            let speech = Speech {
                voice: &settings.voice,
                system: &system,
                volume,
                listen: false,
                search: settings.search,
            };
            self.answer_in_voice(question, &speech, self.recent(), warm)
                .await
        };
        match &outcome {
            Outcome::Spoken { words, model } => {
                eprintln!(
                    "ask: answered by {model} in {:.1} s",
                    started.elapsed().as_secs_f32()
                );
                self.remember(question, words);
            }
            Outcome::Text { text, model } => {
                eprintln!(
                    "ask: answered by {model} in {:.1} s",
                    started.elapsed().as_secs_f32()
                );
                self.remember(question, text);
            }
            Outcome::Failed { why, .. } => eprintln!("ask: no answer: {why:?}"),
        }
        outcome
    }

    async fn answer_in_text(&self, question: &str, search: bool) -> Outcome {
        let (system, history) = (instructions(true, search), self.recent());
        // Model, key, and whether it is asked again without the search.
        let mut queue: std::collections::VecDeque<(String, String, bool)> = self
            .endpoints
            .text_models
            .iter()
            .flat_map(|m| {
                self.pool
                    .keys_for(m)
                    .into_iter()
                    .map(move |k| (m.clone(), k, false))
            })
            .collect();
        let Some(first) = queue.pop_front() else {
            return failed(self.empty_why(&self.endpoints.text_models));
        };
        let (http, api) = (&self.http, &self.endpoints.api);
        let (system, history) = (&system, &history);
        let ask = |(model, key, plain): (String, String, bool)| {
            let search = search && !plain && self.may_search(&key, &model);
            async move {
                let result =
                    gemini::text(http, api, &key, &model, system, history, question, search).await;
                (model, key, search, plain, result)
            }
        };
        let started = tokio::time::Instant::now();
        let mut running = futures_util::stream::FuturesUnordered::new();
        running.push(ask(first));
        let hedge = tokio::time::sleep(HEDGE_AFTER);
        tokio::pin!(hedge);
        let (mut passing, mut last_trouble, mut hedged) = (0, None, false);
        loop {
            tokio::select! {
                Some((model, key, searched, plain, result)) = futures_util::StreamExt::next(&mut running) => match result {
                    Ok(text) => {
                        self.pool.worked(&key, &model);
                        if plain {
                            self.refuse_search(&key, &model);
                        }
                        if search {
                            *self.searched.lock().unwrap() = Some(searched);
                        }
                        return Outcome::Text { text: sayable(&text), model };
                    }
                    // The same key and model, at once, without the search.
                    Err(failure) if searched && may_be_the_search(&failure) => {
                        self.suspect_search(&key, &model, &failure);
                        queue.push_front((model, key, true));
                        if running.is_empty()
                            && let Some(next) = queue.pop_front()
                        {
                            running.push(ask(next));
                        }
                    }
                    Err(failure) => {
                        if !self.note(&key, &model, &failure) {
                            return failed(Why::Question);
                        }
                        if let Failure::Passing(detail) = &failure {
                            passing += 1;
                            last_trouble = Some(detail.clone());
                            if passing > PASSING_TRIES {
                                return failed(Why::Trouble(detail.clone()));
                            }
                        }
                        // This model is not there: its other keys would only find the same.
                        if matches!(failure, Failure::Model(_)) {
                            queue.retain(|(m, _, _)| *m != model);
                        }
                        // Once the first was slow, two stay in flight; otherwise one.
                        let fresh = running.is_empty();
                        let wanted = if hedged && !fresh { 2 } else { 1 };
                        while running.len() < wanted {
                            let Some(next) = queue.pop_front() else { break };
                            running.push(ask(next));
                        }
                        if running.is_empty() {
                            break;
                        }
                        if fresh && !hedged {
                            hedge.as_mut().reset(tokio::time::Instant::now() + HEDGE_AFTER);
                        }
                    }
                },
                // The answer is slow: ask the next candidate too and take whichever is first.
                () = &mut hedge, if !hedged && running.len() == 1 && !queue.is_empty() => {
                    hedged = true;
                    if let Some(next) = queue.pop_front() {
                        running.push(ask(next));
                    }
                }
                () = tokio::time::sleep_until(started + GIVE_UP) => {
                    return failed(Why::Trouble(last_trouble.unwrap_or_else(|| "too slow".into())));
                }
            }
        }
        match (self.empty_why(&self.endpoints.text_models), last_trouble) {
            // Keys are there, but every try failed on the way.
            (Why::Refused | Why::Trouble(_), Some(trouble)) => failed(Why::Trouble(trouble)),
            (why, _) => failed(why),
        }
    }

    /// Speaks the answer to `question`; `warm` is a session opened while it was said, the
    /// first candidate when it is there.
    async fn answer_in_voice(
        &self,
        question: &str,
        speech: &Speech<'_>,
        history: Vec<Turn>,
        mut warm: Option<(String, Live)>,
    ) -> Outcome {
        let (voice, system) = (speech.voice, speech.system);
        let (started, mut passing, mut last_trouble) = (Instant::now(), 0, None);
        for model in &self.endpoints.live_models {
            let mut keys: std::collections::VecDeque<String> = self.pool.keys_for(model).into();
            if let Some((key, live)) = &warm
                && &live.model == model
            {
                keys.retain(|k| k != key);
                keys.push_front(key.clone());
            }
            // A key asked again without the search, after a failure with it.
            let mut plain_for: Option<String> = None;
            while let Some(key) = keys.pop_front() {
                if started.elapsed() > GIVE_UP {
                    if let Some((_, live)) = warm.take() {
                        live.close().await;
                    }
                    return failed(Why::Trouble(
                        last_trouble.unwrap_or_else(|| "too slow".into()),
                    ));
                }
                let ready = warm
                    .as_ref()
                    .is_some_and(|(k, live)| *k == key && &live.model == model);
                let opening = tokio::time::Instant::now();
                let plain = plain_for.take_if(|k| *k == key).is_some();
                let mut search = !plain && speech.search && self.may_search(&key, model);
                let opened = match warm.take_if(|_| ready) {
                    Some((_, live)) => {
                        search = live.search;
                        Ok(live)
                    }
                    None => {
                        Live::open(
                            &self.http,
                            &self.endpoints.live,
                            &key,
                            model,
                            &voice_for(model, voice),
                            system,
                            search,
                        )
                        .await
                    }
                };
                let session = opening.elapsed();
                let result = match opened {
                    Ok(mut live) => {
                        let result = self.speak(&mut live, &history, question, speech).await;
                        live.close().await;
                        result
                    }
                    Err(failure) => Err(Ok(failure)),
                };
                match result {
                    Ok((words, first)) => {
                        let first = first.map_or_else(
                            || "-".to_owned(),
                            |f| {
                                format!(
                                    "{} ms",
                                    f.saturating_duration_since(started.into()).as_millis()
                                )
                            },
                        );
                        eprintln!(
                            "ask: {model} {}: session {} ms{}, first speech {first} after the question",
                            keys::mask(&key),
                            session.as_millis(),
                            if ready {
                                " (opened while it was said)"
                            } else {
                                ""
                            }
                        );
                        self.pool.worked(&key, model);
                        if plain {
                            self.refuse_search(&key, model);
                        }
                        if speech.search {
                            *self.searched.lock().unwrap() = Some(search);
                        }
                        if let Some((_, live)) = warm.take() {
                            live.close().await;
                        }
                        return Outcome::Spoken {
                            words,
                            model: model.clone(),
                        };
                    }
                    // The speaker could not play it: no other key would change that.
                    Err(Err(why)) => return failed(Why::Speaker(why)),
                    // The same key and model, at once, without the search.
                    Err(Ok(failure)) if search && may_be_the_search(&failure) => {
                        self.suspect_search(&key, model, &failure);
                        plain_for = Some(key.clone());
                        keys.push_front(key);
                    }
                    Err(Ok(failure)) => {
                        if !self.note(&key, model, &failure) {
                            return failed(Why::Question);
                        }
                        if let Failure::Passing(detail) = &failure {
                            passing += 1;
                            last_trouble = Some(detail.clone());
                            if passing > PASSING_TRIES {
                                return failed(Why::Trouble(detail.clone()));
                            }
                        }
                        // This model is not there: the other keys would only find the same.
                        if matches!(failure, Failure::Model(_)) {
                            break;
                        }
                    }
                }
            }
        }
        if let Some((_, live)) = warm.take() {
            live.close().await;
        }
        match (self.empty_why(&self.endpoints.live_models), last_trouble) {
            // Keys are there, but every try failed on the way.
            (Why::Refused | Why::Trouble(_), Some(trouble)) => failed(Why::Trouble(trouble)),
            (why, _) => failed(why),
        }
    }

    /// One spoken answer through the speaker: `Err(Ok)` when Gemini failed before any speech
    /// (try the next candidate), `Err(Err)` when the speaker could not play it, and why.
    async fn speak(
        &self,
        live: &mut Live,
        history: &[Turn],
        question: &str,
        how: &Speech<'_>,
    ) -> Result<(String, Option<tokio::time::Instant>), Result<Failure, String>> {
        let (speech, chunks) = mpsc::unbounded_channel();
        let speaker = tokio::spawn(play(self.socket.clone(), chunks, how.volume, how.listen));
        let answer = live.ask(history, question, &speech).await;
        drop(speech);
        let played = speaker.await.unwrap_or_else(|e| Err(e.to_string()));
        match (answer, played) {
            (Err(failure), _) => Err(Ok(failure)),
            (Ok(_), Err(e)) => {
                eprintln!("ask: speaker: {e}");
                Err(Err(e))
            }
            (Ok(answer), Ok(())) => Ok((answer.words, answer.first)),
        }
    }

    /// A short phrase in `voice` (the test buttons in `/admin`): `phrase` word for word. No
    /// session opened early is taken: it stays for the question it was opened for.
    pub async fn sample(&self, voice: &str, phrase: &str, volume: u16) -> Outcome {
        let system = instructions(false, false);
        let speech = Speech {
            voice,
            system: &system,
            volume,
            listen: false,
            search: false,
        };
        let question = format!("Произнеси дословно: {phrase}");
        self.answer_in_voice(&question, &speech, Vec::new(), None)
            .await
    }

    /// A phrase of the conversation with the agent: answered in its voice, with what was said
    /// so far; Alice listens again afterwards unless this answer ends the conversation (a
    /// goodbye, or its time is up).
    pub async fn talk(
        &self,
        kind: TalkKind,
        said: &str,
        settings: &Settings,
        volume: u16,
    ) -> Outcome {
        let now = Instant::now();
        let (history, started) = {
            let mut talk = self.talk.lock().unwrap();
            let going_on = talk
                .as_ref()
                .is_some_and(|c| kind != TalkKind::Start && c.last.elapsed() < TALK_GAP);
            if !going_on {
                *talk = Some(Conversation {
                    started: now,
                    last: now,
                    turns: Vec::new(),
                });
            }
            let conversation = talk.as_ref().unwrap();
            (conversation.turns.clone(), conversation.started)
        };
        let limit = Duration::from_secs(u64::from(settings.talk_minutes) * 60);
        let over = settings.talk_minutes > 0 && started.elapsed() >= limit;
        let ending = kind == TalkKind::Bye || over;
        let question = talk_question(kind, said, ending);
        let system = settings.agent_instructions();
        let voice = settings.agent_voice();
        let warm = self.take_warm(voice, &system).await;
        let speech = Speech {
            voice,
            system: &system,
            volume,
            listen: !ending,
            search: settings.search,
        };
        let outcome = self
            .answer_in_voice(&question, &speech, history, warm)
            .await;
        match &outcome {
            Outcome::Spoken { words, model } => {
                eprintln!(
                    "ask: {kind:?} of the conversation answered by {model} in {:.1} s{}",
                    now.elapsed().as_secs_f32(),
                    if ending { "; it is over" } else { "" }
                );
                let mut talk = self.talk.lock().unwrap();
                if ending {
                    *talk = None;
                } else if let Some(conversation) = talk.as_mut() {
                    conversation.last = Instant::now();
                    conversation.turns.push(Turn {
                        question: question.clone(),
                        answer: words.trim().to_owned(),
                    });
                    let excess = conversation.turns.len().saturating_sub(TALK_HISTORY_MAX);
                    conversation.turns.drain(..excess);
                }
            }
            Outcome::Failed { why, .. } => eprintln!("ask: no answer in the conversation: {why:?}"),
            Outcome::Text { .. } => {}
        }
        outcome
    }

    /// Checks a key with Google without spending a generation request.
    pub async fn check(&self, key: &str) -> Result<(), Failure> {
        gemini::check_key(&self.http, &self.endpoints.api, key).await
    }

    pub fn keys_path(&self) -> &Path {
        self.pool.path()
    }
}

/// How a spoken answer is given: the voice, the instructions, the owner's loudness and
/// whether Alice listens again afterwards (an answer of the conversation).
struct Speech<'a> {
    voice: &'a str,
    system: &'a str,
    volume: u16,
    listen: bool,
    /// The owner lets Gemini search Google.
    search: bool,
}

fn failed(why: Why) -> Outcome {
    Outcome::Failed {
        say: failure_text(&why),
        why,
    }
}

/// Scales s16le samples by `volume` percent, clipping; a byte left over waits for the next
/// chunk.
fn scale(chunk: &[u8], volume: u16, carry: &mut Option<u8>) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(chunk.len() + 1);
    if let Some(low) = carry.take() {
        bytes.push(low);
    }
    bytes.extend_from_slice(chunk);
    if bytes.len() % 2 == 1 {
        *carry = bytes.pop();
    }
    if volume != 100 {
        let gain = f32::from(volume) / 100.0;
        for pair in bytes.chunks_exact_mut(2) {
            let sample = f32::from(i16::from_le_bytes([pair[0], pair[1]])) * gain;
            let sample = sample.clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
            pair.copy_from_slice(&sample.to_le_bytes());
        }
    }
    bytes
}

/// How soundiya's answer to a stream reads.
#[derive(Debug, PartialEq)]
enum StreamEnd {
    Played,
    /// Cut short on purpose (Alice is listening to a new request, a pause): not a failure.
    Cut,
    /// The speaker was busy with another message; nothing of this one played.
    Busy,
    Failed(String),
}

fn stream_end(answer: &str, all_written: bool) -> StreamEnd {
    let answer = answer.trim();
    if answer.starts_with("OK") {
        StreamEnd::Played
    } else if answer.contains("another message") {
        StreamEnd::Busy
    } else if answer.contains("cut short") {
        StreamEnd::Cut
    } else if answer.is_empty() && all_written {
        StreamEnd::Played
    } else if answer.is_empty() {
        StreamEnd::Failed("soundiya broke the stream off".into())
    } else {
        StreamEnd::Failed(answer.trim_start_matches("ERROR").trim().to_owned())
    }
}

/// Everything soundiya answers on a connection, kept also when the connection then breaks.
async fn read_answer(mut reader: tokio::net::unix::OwnedReadHalf) -> String {
    let (mut bytes, mut buffer) = (Vec::new(), [0u8; 512]);
    while bytes.len() < 4096 {
        match reader.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(n) => bytes.extend_from_slice(&buffer[..n]),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Plays speech as it arrives: once the first chunk is there, a `VOICESTREAM` to soundiya
/// takes it and everything after. soundiya's answer is read meanwhile, so a refusal or a cut
/// is seen at once and its reason is not lost. A speaker still busy with something else (the
/// end of a voice message) is waited for a few seconds; nothing at all arriving is fine.
async fn play(
    socket: PathBuf,
    mut chunks: mpsc::UnboundedReceiver<Vec<u8>>,
    volume: u16,
    listen: bool,
) -> Result<(), String> {
    let Some(first) = chunks.recv().await else {
        return Ok(());
    };
    let mut carry = None;
    // Everything sent so far, until the stream is surely accepted: a stream refused at its
    // start (the speaker busy) is sent again whole.
    let mut sent = scale(&first, volume, &mut carry);
    let started = Instant::now();
    loop {
        let stream = UnixStream::connect(&socket)
            .await
            .map_err(|_| "soundiya не запущен".to_owned())?;
        let (reader, mut writer) = stream.into_split();
        let mut answer = tokio::spawn(read_answer(reader));
        let connected = Instant::now();
        let header = format!(
            "VOICESTREAM {}{}\n",
            gemini::SPEECH_RATE,
            if listen { " listen" } else { "" }
        );
        let mut written = writer.write_all(header.as_bytes()).await.is_ok()
            && writer.write_all(&sent).await.is_ok();
        let (mut accepted, mut early) = (false, None);
        while written {
            tokio::select! {
                // soundiya answered before the end: it refused or cut the stream.
                done = &mut answer => {
                    early = Some(done.unwrap_or_default());
                    break;
                }
                chunk = chunks.recv() => match chunk {
                    Some(chunk) => {
                        let bytes = scale(&chunk, volume, &mut carry);
                        written = writer.write_all(&bytes).await.is_ok();
                        if !accepted && written && connected.elapsed() >= ACCEPTED_AFTER {
                            accepted = true;
                            sent = Vec::new();
                        }
                        if !accepted {
                            sent.extend_from_slice(&bytes);
                        }
                    }
                    None => break,
                },
            }
        }
        let all_written = written && early.is_none();
        let _ = writer.shutdown().await;
        let answer = match early {
            Some(text) => text,
            None => tokio::time::timeout(PLAYED_WITHIN, &mut answer)
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default(),
        };
        match stream_end(&answer, all_written) {
            StreamEnd::Played => return Ok(()),
            StreamEnd::Cut => {
                eprintln!("ask: the speaker cut the answer short ({})", answer.trim());
                return Ok(());
            }
            StreamEnd::Busy if !accepted && started.elapsed() < SPEAKER_WAIT => {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            StreamEnd::Busy => return Err("the speaker is busy with another message".into()),
            StreamEnd::Failed(why) => return Err(why),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The minute turns between the warm-up hint and the question: the early session still
    /// serves it. Other instructions (another character, other rules) do not get it.
    #[test]
    fn an_early_session_outlives_the_minute() {
        let then = "Сейчас у пользователя суббота, 13 декабря 2026, 09:59. Коротко.";
        let now = "Сейчас у пользователя суббота, 13 декабря 2026, 10:00. Коротко.";
        assert_eq!(without_clock(then), without_clock(now));
        assert_ne!(
            without_clock(then),
            without_clock(&now.replace("Коротко", "Подробно"))
        );
        assert_eq!(
            without_clock("в 7:30 и 12:345, «Ю»"),
            "в 7:30 и 5, «Ю»".as_bytes()
        );
        let friend = talk_instructions("Вика", true, 0, "friend", "", false);
        let tales = talk_instructions("Вика", true, 0, "storyteller", "", false);
        assert_ne!(without_clock(&friend), without_clock(&tales));
    }

    #[test]
    fn voices_fall_back_on_older_models() {
        assert_eq!(
            voice_for("gemini-4-live", "ru-ru-podcaster-1"),
            "ru-ru-podcaster-1"
        );
        assert_eq!(voice_for("gemini-3.8-live", "ru-ru-podcaster-1"), "Sulafat");
        assert_eq!(voice_for("gemini-3.8-live", "ru-ru-concierge-1"), "Charon");
        assert_eq!(voice_for("gemini-3.8-live", "Kore"), "Kore");
        assert_eq!(voice_name("ru-ru-concierge-1"), "Консьерж");
        assert_eq!(voice_name(ALICE), "Алиса");
        assert_eq!(voice_name("Unknown"), "Unknown");
        // Every voice id fits a button's data next to its prefix.
        assert!(VOICES.iter().all(|v| v.id.len() + "x:aivs:".len() <= 64));
    }

    #[test]
    fn settings_round_trip_and_name_their_topics() {
        let settings: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings, Settings::default());
        assert_eq!(settings.voice, DEFAULT_VOICE);
        assert_eq!(settings.skip_argument(), "*");
        let none = Settings {
            skip: Some(Vec::new()),
            ..Settings::default()
        };
        assert_eq!(none.skip_argument(), "-");
        let mine = Settings {
            skip: Some(vec!["погод".into(), "курс доллар".into()]),
            ..Settings::default()
        };
        assert_eq!(mine.skip_argument(), "погод,курс доллар");
        let many = Settings {
            skip: Some(vec!["слово".repeat(5); 40]),
            ..Settings::default()
        };
        assert!(many.skip_argument().chars().count() <= 250);
        assert_eq!(parse_skip(""), None);
        assert_eq!(parse_skip("*"), Some(None));
        assert_eq!(parse_skip("-"), Some(Some(Vec::new())));
        assert_eq!(
            parse_skip(" Погода!, курс  Доллара ,, ёлка"),
            Some(Some(vec![
                "погода".into(),
                "курс доллара".into(),
                "елка".into()
            ]))
        );
        assert_eq!(parse_skip(", ,"), None);
    }

    #[test]
    fn alice_gets_short_plain_text() {
        assert_eq!(sayable("**Около** трёх\nдней. `#1`"), "Около трёх дней. 1");
        let long = format!(
            "{} Конец предложения. {}",
            "слово ".repeat(40),
            "ещё ".repeat(60)
        );
        let said = sayable(&long);
        assert!(said.chars().count() <= SAY_MAX);
        assert!(said.ends_with("предложения."));
        let unbroken = "а".repeat(500);
        assert_eq!(sayable(&unbroken).chars().count(), SAY_MAX);
        let words = "слово ".repeat(100);
        let said = sayable(&words);
        assert!(said.ends_with('…') && said.chars().count() <= SAY_MAX);
    }

    #[test]
    fn speech_is_scaled_and_odd_bytes_wait() {
        let mut carry = None;
        assert_eq!(scale(&[0x10, 0x00, 0x20], 100, &mut carry), [0x10, 0x00]);
        assert_eq!(carry, Some(0x20));
        assert_eq!(scale(&[0x00], 100, &mut carry), [0x20, 0x00]);
        let loud = i16::MAX / 2 + 100;
        let out = scale(&loud.to_le_bytes(), 200, &mut carry);
        assert_eq!(i16::from_le_bytes([out[0], out[1]]), i16::MAX);
        let out = scale(&1000i16.to_le_bytes(), 50, &mut carry);
        assert_eq!(i16::from_le_bytes([out[0], out[1]]), 500);
    }

    #[test]
    fn instructions_name_the_date_and_the_length() {
        assert!(instructions(true, false).contains("250 символов"));
        assert!(!instructions(false, false).contains("250 символов"));
        assert!(instructions(false, false).contains("Сейчас у пользователя"));
        assert!(failure_text(&Why::NoKeys).contains("Ключ"));
        assert!(Why::NoKeys.alert().is_some() && Why::Question.alert().is_none());
    }

    #[test]
    fn answers_are_short_and_never_wake_the_station() {
        assert!(instructions(false, false).contains("до тридцати слов"));
        assert!(instructions(false, false).contains(NO_WAKE_WORDS));
        // Alice reads her own text: her name does not wake her.
        assert!(!instructions(true, false).contains(NO_WAKE_WORDS));
        let agent = talk_instructions("Витя", false, 0, "friend", "", false);
        assert!(agent.starts_with("Тебя зовут Витя; о себе говори в мужском роде"));
        assert!(agent.contains(NO_WAKE_WORDS) && agent.contains("Сейчас у собеседника"));
        assert!(!agent.contains("ребёнок"));
        let child = talk_instructions("Маша", false, 5, "friend", "", false);
        assert!(child.contains("Твоему собеседнику 5 лет: это ребёнок"));
        assert!(child.contains("спросить маму или папу"));
        assert!(child.contains("личные данные"));
    }

    /// "Вика": she speaks of herself in the feminine, and so does every character.
    #[test]
    fn a_she_is_told_so_and_gets_the_feminine_characters() {
        let she = talk_instructions("Вика", true, 5, "friend", "", false);
        assert!(she.starts_with("Тебя зовут Вика; о себе говори в женском роде: «я рада»"));
        assert!(she.contains("Ты собеседница в умной колонке"));
        assert!(she.contains("Ты добрая, весёлая и любознательная"));
        assert!(she.contains("Будь тёплой и терпеливой"));
        assert!(!she.contains("Ты добрый") && !she.contains("тёплым"));
        for c in CHARACTERS {
            assert_ne!(c.title(true), c.title(false), "{}", c.id);
            assert_ne!(c.manner(true), c.manner(false), "{}", c.id);
            let her = talk_instructions("Вика", true, 0, c.id, "", false);
            assert!(her.contains(c.manner(true)) && !her.contains(c.manner(false)));
        }
        assert_eq!(character("joker").title(true), "Хохотушка");
        // Settings stored before this choice: a he, and nothing new is written for him.
        let old: Settings = serde_json::from_str(r#"{"talk":true,"name":"Витя"}"#).unwrap();
        assert!(!old.she);
        assert!(!serde_json::to_string(&old).unwrap().contains("she"));
    }

    #[test]
    fn a_character_and_the_owners_rules_come_on_top_of_what_always_holds() {
        let calm = talk_instructions("Витя", false, 5, "calm", "", false);
        assert!(calm.contains("Ты спокойный и ласковый"));
        assert!(calm.contains(NO_WAKE_WORDS) && calm.contains("спросить маму или папу"));
        assert!(!calm.contains("Правила от родителей"));
        // An unknown character is the default one.
        assert!(talk_instructions("Витя", false, 0, "pirate", "", false).contains("как друг"));
        let ruled = talk_instructions(
            "Витя",
            false,
            5,
            "friend",
            "  Ребёнка зовут Олег.\n\n\tОн любит поезда.\u{7}  ",
            false,
        );
        assert!(ruled.ends_with(
            "если они не противоречат всему, что сказано выше:\nРебёнка зовут Олег.\nОн любит поезда."
        ));
        // The owner's rules come last: they cannot drop the rules above.
        let at = |needle: &str| ruled.find(needle).unwrap();
        assert!(at("Правила от родителей") > at(NO_WAKE_WORDS));
        assert!(at("Правила от родителей") > at("спросить маму или папу"));
        assert_eq!(
            clean_rules(&"я".repeat(2000)).chars().count(),
            MAX_RULES_CHARS
        );
        assert_eq!(clean_rules(" \n \n"), "");
        assert_eq!(character("joker").name, "Весельчак");
        assert_eq!(character("").id, DEFAULT_CHARACTER);
        assert_eq!(talk_length(10), "до 10 мин");
        assert_eq!(talk_length(60), "до 1 ч");
        assert_eq!(talk_length(120), "до 2 ч");
        assert_eq!(talk_length(0), "без ограничения");
        let old: Settings = serde_json::from_str(r#"{"talk":true}"#).unwrap();
        assert_eq!((old.character.as_str(), old.rules.as_str()), ("friend", ""));
        assert!(!serde_json::to_string(&old).unwrap().contains("rules"));
    }

    #[test]
    fn the_agent_is_told_what_the_phrase_is() {
        assert!(talk_question(TalkKind::Start, "", false).contains("Поздоровайся"));
        assert_eq!(
            talk_question(TalkKind::Start, "почему небо синее", false),
            "почему небо синее"
        );
        assert_eq!(talk_question(TalkKind::Say, "а трава?", false), "а трава?");
        let bye = talk_question(TalkKind::Bye, "пока", true);
        assert!(bye.starts_with("пока\n") && bye.contains("Попрощайся"));
        assert!(!bye.contains("Время разговора вышло"));
        let last = talk_question(TalkKind::Say, "а луна?", true);
        assert!(last.starts_with("а луна?") && last.contains("Время разговора вышло"));
        assert_eq!(TalkKind::parse("start"), Some(TalkKind::Start));
        assert_eq!(TalkKind::parse("bye"), Some(TalkKind::Bye));
        assert_eq!(TalkKind::parse("later"), None);
    }

    #[test]
    fn with_search_the_fresh_topics_go_to_gemini() {
        let off = Settings::default();
        assert_eq!(
            (off.alice_topics(), off.skip_argument()),
            (None, "*".to_owned())
        );
        let on = Settings {
            search: true,
            ..off.clone()
        };
        let kept = on.skip_argument();
        assert!(
            kept.starts_with("таймер,будильник,напомин,что игра,"),
            "{kept}"
        );
        for fresh in ["погод", "курс", "пробк", "новост"] {
            assert!(!kept.contains(fresh), "{kept}");
        }
        assert_eq!(kept.split(',').count(), ALICE_TOPICS.len() - 9);
        // The owner's own list loses its fresh topics too; nothing left: everything to Gemini.
        let own = Settings {
            skip: Some(vec!["курс доллар".into(), "сказк".into()]),
            ..on.clone()
        };
        assert_eq!(own.skip_argument(), "сказк");
        let fresh_only = Settings {
            skip: Some(vec!["погод".into()]),
            ..on.clone()
        };
        assert_eq!(fresh_only.skip_argument(), "-");
        let none = Settings {
            skip: Some(Vec::new()),
            ..on.clone()
        };
        assert_eq!(none.skip_argument(), "-");
        assert_eq!(
            Settings {
                search: false,
                ..own
            }
            .skip_argument(),
            "курс доллар,сказк"
        );
        // The search is saved only when it is on: older builds read the file as before.
        assert!(!serde_json::to_string(&off).unwrap().contains("search"));
        let saved = serde_json::to_string(&on).unwrap();
        assert!(serde_json::from_str::<Settings>(&saved).unwrap().search);
        // What Gemini is told about fresh data.
        assert!(instructions(false, true).contains("ищи в Google"));
        assert!(!instructions(false, false).contains("Google"));
        assert!(instructions(true, true).contains("250 символов"));
        assert!(on.agent_instructions().contains("ищи в Google"));
        assert!(!off.agent_instructions().contains("Google"));
        assert_ne!(
            without_clock(&instructions(false, true)),
            without_clock(&instructions(false, false))
        );
    }

    #[test]
    fn failures_the_search_may_be_behind_are_asked_again_without_it() {
        let quota = "You exceeded your current quota, please check your plan and billing details.";
        assert!(may_be_the_search(&gemini::classify_text(quota, "")));
        assert!(may_be_the_search(&Failure::Model(
            "Search Grounding is not supported".into()
        )));
        assert!(!may_be_the_search(&Failure::Passing("timeout".into())));
        assert!(!may_be_the_search(&Failure::Refused("blocked".into())));
        assert!(!may_be_the_search(&Failure::Key {
            limit: Limit::Invalid,
            detail: String::new(),
        }));
    }

    #[test]
    fn conversations_are_asked_for_with_the_agents_name() {
        // Old access.json: conversations off, Витя, the concierge, ten minutes.
        let old: Settings = serde_json::from_str(r#"{"on":true,"voice":"Kore"}"#).unwrap();
        assert!(!old.talk && old.listens());
        assert_eq!(old.name, "Витя");
        assert_eq!(old.agent_voice(), DEFAULT_TALK_VOICE);
        assert_eq!((old.child_age, old.talk_minutes), (0, 10));
        assert_eq!(old.questions_argument(20_000), "20000 *");
        let both = Settings {
            talk: true,
            ..old.clone()
        };
        assert_eq!(both.questions_argument(20_000), "20000 chat=Витя *");
        let talk_only = Settings {
            on: false,
            skip: Some(Vec::new()),
            ..both.clone()
        };
        assert!(talk_only.listens());
        assert_eq!(talk_only.questions_argument(5), "5 chat=Витя ask=0 -");
        assert!(!Settings::default().listens());
        // A name soundiya cannot take is not sent; a voice that is not Gemini's is not used.
        let odd = Settings {
            name: "R2-D2".into(),
            talk_voice: ALICE.into(),
            ..both
        };
        assert_eq!(odd.questions_argument(5), "5 *");
        assert_eq!(odd.agent_voice(), DEFAULT_TALK_VOICE);
    }

    #[test]
    fn names_are_checked_and_declined() {
        assert_eq!(agent_name(" витя "), Some("Витя".into()));
        assert_eq!(agent_name("ДЖАРВИС"), Some("Джарвис".into()));
        assert_eq!(agent_name("Алёна"), Some("Алёна".into()));
        for bad in ["", "я", "два слова", "R2D2", "Витя!", &"а".repeat(21)] {
            assert_eq!(agent_name(bad), None, "{bad}");
        }
        for (name, with, call) in [
            ("Витя", "Витей", "Витю"),
            ("Маша", "Машей", "Машу"),
            ("Нина", "Ниной", "Нину"),
            ("Олег", "Олегом", "Олега"),
            ("Андрей", "Андреем", "Андрея"),
            ("Игорь", "Игорем", "Игоря"),
            ("Лео", "Лео", "Лео"),
        ] {
            assert_eq!(instrumental(name), with);
            assert_eq!(accusative(name), call);
        }
        assert_eq!(years(1), "1 год");
        assert_eq!(years(3), "3 года");
        assert_eq!(years(5), "5 лет");
        assert_eq!(years(11), "11 лет");
        assert_eq!(years(12), "12 лет");
    }

    #[test]
    fn soundiyas_answer_to_a_stream_is_read_right() {
        assert_eq!(
            stream_end("OK voicestream 3.1 s\n", true),
            StreamEnd::Played
        );
        assert_eq!(
            stream_end("ERROR voice: another message is playing\n", false),
            StreamEnd::Busy
        );
        assert_eq!(
            stream_end("ERROR voicestream: cut short: Alice is listening\n", false),
            StreamEnd::Cut
        );
        assert_eq!(
            stream_end(
                "ERROR voicestream: failed: audio device default: bad rate\n",
                false
            ),
            StreamEnd::Failed("voicestream: failed: audio device default: bad rate".into())
        );
        assert_eq!(stream_end("", true), StreamEnd::Played);
        assert!(matches!(stream_end("", false), StreamEnd::Failed(_)));
    }

    /// soundiya refuses at once and closes without reading the speech: the reason still
    /// arrives, and the speech is not counted as played.
    #[tokio::test]
    async fn a_stream_soundiya_cannot_play_fails_with_its_reason() {
        use tokio::{io::AsyncBufReadExt, net::UnixListener};
        let path =
            std::env::temp_dir().join(format!("soundiya-tg-fail-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            for reply in [
                &b"ERROR voicestream: failed: audio device default: snd_pcm_hw_params\n"[..],
                &b"ERROR voicestream: cut short: Alice is listening\n"[..],
            ] {
                let (stream, _) = listener.accept().await.unwrap();
                let (r, mut w) = stream.into_split();
                let mut line = String::new();
                tokio::io::BufReader::new(r)
                    .read_line(&mut line)
                    .await
                    .unwrap();
                w.write_all(reply).await.unwrap();
                // Closed with the speech unread, as soundiya does.
            }
        });
        for expected in [
            Err("voicestream: failed: audio device default: snd_pcm_hw_params".to_owned()),
            Ok(()),
        ] {
            let (sender, chunks) = mpsc::unbounded_channel();
            let player = tokio::spawn(play(path.clone(), chunks, 100, false));
            // Speech keeps coming while soundiya already gave up.
            for _ in 0..50 {
                if sender.send(vec![0; 4800]).is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            drop(sender);
            assert_eq!(player.await.unwrap(), expected);
        }
        server.await.unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn speech_goes_to_soundiya_as_one_stream_and_a_busy_speaker_is_waited_for() {
        use tokio::{io::AsyncBufReadExt, net::UnixListener};
        let path =
            std::env::temp_dir().join(format!("soundiya-tg-stream-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            // The first try finds the speaker busy.
            let (busy, _) = listener.accept().await.unwrap();
            let (r, mut w) = busy.into_split();
            let mut line = String::new();
            tokio::io::BufReader::new(r)
                .read_line(&mut line)
                .await
                .unwrap();
            w.write_all(b"ERROR voice: another message is playing\n")
                .await
                .unwrap();
            drop(w);
            let (stream, _) = listener.accept().await.unwrap();
            let (r, mut w) = stream.into_split();
            let mut reader = tokio::io::BufReader::new(r);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            let mut audio = Vec::new();
            reader.read_to_end(&mut audio).await.unwrap();
            w.write_all(b"OK voicestream 0.0 s\n").await.unwrap();
            (line, audio)
        });
        let (sender, chunks) = mpsc::unbounded_channel();
        let player = tokio::spawn(play(path.clone(), chunks, 100, false));
        sender.send(vec![1, 2, 3]).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        sender.send(vec![4, 5]).unwrap();
        drop(sender);
        assert_eq!(player.await.unwrap(), Ok(()));
        let (line, audio) = server.await.unwrap();
        assert_eq!(line, "VOICESTREAM 24000\n");
        assert_eq!(audio, [1, 2, 3, 4]);
        // Nothing to say: no stream at all.
        let (sender, chunks) = mpsc::unbounded_channel::<Vec<u8>>();
        drop(sender);
        assert_eq!(play(path.clone(), chunks, 100, false).await, Ok(()));
        let _ = std::fs::remove_file(&path);
    }
}
