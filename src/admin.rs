//! The owner's menu (`/admin`): listeners and their rights, voice messages, updates.
//! Pure views; the bot applies the button presses (callback data `x:...`).
use crate::{
    access::{Access, Listener},
    ask::{
        self, Settings, clock,
        keys::{KeyStatus, Limit},
    },
    config::VoiceFrom,
    view::{button, esc},
    voice,
};
use serde_json::{Value, json};

/// The `/voicevol` step of the −/+ buttons.
pub const VOLUME_STEP: u16 = 25;

pub fn mode_text(mode: VoiceFrom) -> &'static str {
    match mode {
        VoiceFrom::Owners => "владелец и отмеченные слушатели",
        VoiceFrom::All => "все слушатели",
        VoiceFrom::Off => "выключены для всех",
    }
}

/// The voice mode button walks through the three modes.
pub fn next_mode(mode: VoiceFrom) -> VoiceFrom {
    match mode {
        VoiceFrom::Owners => VoiceFrom::All,
        VoiceFrom::All => VoiceFrom::Off,
        VoiceFrom::Off => VoiceFrom::Owners,
    }
}

/// May this listener send voice messages under `mode`?
pub fn listener_voice(listener: &Listener, mode: VoiceFrom) -> bool {
    match mode {
        VoiceFrom::All => true,
        VoiceFrom::Owners => listener.voice,
        VoiceFrom::Off => false,
    }
}

/// `panel`: the web panel's address and PIN while it is on.
pub fn home(access: &Access, mode: VoiceFrom, panel: Option<(String, String)>) -> (String, Value) {
    let volume = access.voice_volume();
    let panel_text = match &panel {
        Some((address, pin)) => format!(
            "включена — {} · PIN <tg-spoiler>{}</tg-spoiler>\n\
             <i>Открывается только из домашней сети</i>",
            esc(address),
            esc(pin)
        ),
        None => "выключена".to_owned(),
    };
    let text = format!(
        "⚙️ <b>Управление колонкой</b>\n\n\
         👥 Слушателей: {}\n\
         🎙 Голосовые: {}\n\
         🔊 Громкость голосовых: {volume} % от автоуровня\n\
         🗣 «Алиса, передай …»: {}\n\
         🧠 «Алиса, узнай …»: {}\n\
         🌐 Веб-панель: {panel_text}\n\
         🕐 Время: {}",
        access.listeners.len(),
        mode_text(mode),
        if access.speaker_messages() {
            "включено — получат ты и слушатели"
        } else {
            "выключено"
        },
        ask_state(&access.ask()),
        time_state(access.tz.as_deref(), clock::now())
    );
    let keyboard = json!({"inline_keyboard": [
        [button(&format!("👥 Слушатели ({})", access.listeners.len()), "x:list")],
        [button(&format!("🎙 Голосовые: {} ▸", short_mode(mode)), "x:vm")],
        [
            button("🔉 −25", "x:vv:-"),
            button(&format!("🎙 {volume} %"), "x:home"),
            button("🔊 +25", "x:vv:+"),
        ],
        [button(
            if access.speaker_messages() { "🗣 Сообщения с колонки: вкл" } else { "🗣 Сообщения с колонки: выкл" },
            "x:sm",
        )],
        [button(
            if access.ask().on { "🧠 «Алиса, узнай»: вкл ▸" } else { "🧠 «Алиса, узнай»: выкл ▸" },
            "x:ai",
        )],
        [button("▶️ YouTube ▸", "x:yt")],
        [button(
            if panel.is_some() { "🌐 Веб-панель: вкл" } else { "🌐 Веб-панель: выкл" },
            "x:pn",
        )],
    ]});
    let mut keyboard = keyboard;
    if panel.is_some()
        && let Some(rows) = keyboard["inline_keyboard"].as_array_mut()
    {
        rows.push(json!([button(
            "🔑 Новый PIN — выйти на всех устройствах",
            "x:pin"
        )]));
    }
    if let Some(rows) = keyboard["inline_keyboard"].as_array_mut() {
        rows.push(json!([button("🕐 Часовой пояс ▸", "x:tz")]));
        rows.push(json!([button("🔄 Обновления", "x:upd")]));
    }
    (text, keyboard)
}

/// "11:42, Берлин, Париж, Варшава (UTC+1)" at `now`; the speaker's own clock when no zone
/// is chosen.
fn time_state(zone: Option<&str>, now: u64) -> String {
    match zone.and_then(clock::zone) {
        Some(zone) => {
            let offset = zone.offset_at(now);
            format!(
                "{}, {} ({})",
                clock::local_clock(now, offset),
                zone.name,
                clock::utc_label(offset)
            )
        }
        None => {
            let offset = clock::station_offset();
            format!(
                "{}, как на часах колонки ({})",
                clock::local_clock(now, offset),
                clock::utc_label(offset)
            )
        }
    }
}

/// The time zones to choose from; `zone`: the chosen one.
pub fn zones_menu(zone: Option<&str>, now: u64) -> (String, Value) {
    let text = format!(
        "🕐 <b>Часовой пояс</b>\n\n\
         Сейчас: {}\n\n\
         По нему бот называет время пауз ключей Gemini, а Gemini знает, который час и какой \
         сегодня день. Летнее время переводится само.",
        time_state(zone, now)
    );
    let chosen = zone.and_then(clock::zone).map(|z| z.id);
    let mut rows: Vec<Value> = clock::ZONES
        .iter()
        .map(|z| {
            let mark = if chosen == Some(z.id) { "✅ " } else { "" };
            json!([button(
                &format!("{mark}{} · {}", z.name, clock::utc_label(z.offset_at(now))),
                &format!("x:tzs:{}", z.id)
            )])
        })
        .collect();
    let station = clock::utc_label(clock::station_offset());
    rows.push(json!([button(
        &format!(
            "{}Как на часах колонки · {station}",
            if chosen.is_none() { "✅ " } else { "" }
        ),
        "x:tzs:-"
    )]));
    rows.push(json!([button("← Назад", "x:home")]));
    (text, json!({"inline_keyboard": rows}))
}

/// The speaker's YouTube sign-in, as soundiya tells it (`YTAUTH`).
#[derive(Debug, Default, Clone, serde::Deserialize)]
pub struct YouTubeStatus {
    #[serde(default)]
    pub signed_in: bool,
    #[serde(default)]
    pub name: String,
    /// The code still waited for at `url`, and for how many seconds more.
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub expires_in: u64,
    /// Why the last sign-in did not happen.
    #[serde(default)]
    pub error: String,
    /// Whether what plays goes to the account's watch history; `None`: this soundiya does not
    /// know how (before v0.1.10-bot.12).
    #[serde(default)]
    pub history: Option<bool>,
}

/// The speaker's sign-in to Yandex Music, as soundiya tells it (`YMAUTH`).
#[derive(Debug, Default, Clone, serde::Deserialize)]
pub struct YandexStatus {
    #[serde(default)]
    pub signed_in: bool,
    /// Whether the account has Plus; `None`: not known yet.
    #[serde(default)]
    pub plus: Option<bool>,
    /// The code still waited for at `url`, and for how many seconds more.
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub expires_in: u64,
    /// Why the last sign-in did not happen.
    #[serde(default)]
    pub error: String,
}

/// YouTube: the account, the sign-in with a code, the liked videos.
pub fn youtube_menu(status: Result<&YouTubeStatus, &str>) -> (String, Value) {
    let mut text = "▶️ <b>YouTube</b>\n\
                    Колонке: «Алиса, включи на ютубе Сплин», «Алиса, ютуб, Сплин», «Алиса, \
                    включи мои лайки на ютубе». В чате: «ютуб Сплин».\n\n"
        .to_owned();
    let back = button("⬅️ Назад", "x:home");
    let status = match status {
        Ok(status) => status,
        Err(problem) => {
            text += &format!("⚠️ {}", esc(problem));
            return (text, json!({"inline_keyboard": [[back]]}));
        }
    };
    let rows = if status.signed_in {
        let name = if status.name.is_empty() {
            "аккаунт Google"
        } else {
            &status.name
        };
        text += &format!("Аккаунт: <b>{}</b> — вход выполнен.", esc(name));
        vec![
            json!([button("❤️ Включить мои лайки", "x:ytp")]),
            json!([button("🚪 Выйти из аккаунта", "x:ytx"), back]),
        ]
    } else if !status.code.is_empty() {
        let minutes = status.expires_in.div_ceil(60).max(1);
        text += &format!(
            "🔑 Открой {} и введи код:\n\n<code>{}</code>\n\n\
             Вход как на телевизоре: пароль вводишь только у Google. Код действует ещё {minutes} \
             мин; бот сам заметит вход.",
            esc(&status.url),
            esc(&status.code)
        );
        vec![json!([
            button("🔄 Проверить", "x:yt"),
            button("🔑 Новый код", "x:ytl"),
            back
        ])]
    } else {
        text += "Аккаунт: вход не выполнен. Без входа нет лайков, а поиск работает как гость.";
        if !status.error.is_empty() {
            text += &format!("\n\n⚠️ Прошлый вход не удался: {}", esc(&status.error));
        }
        vec![json!([button("🔑 Войти", "x:ytl"), back])]
    };
    (text, json!({"inline_keyboard": rows}))
}

/// "включено — голос Ведущая" for the `/admin` overview.
fn ask_state(settings: &Settings) -> String {
    if settings.on {
        format!(
            "включено — голос {}",
            esc(&ask::voice_name(&settings.voice))
        )
    } else {
        "выключено".into()
    }
}

/// How a key stands, in a few words.
fn key_line(key: &KeyStatus, offset: i64) -> String {
    let until = |t: u64| {
        if t == u64::MAX {
            String::new()
        } else {
            format!(" до {}", clock::local_clock(t, offset))
        }
    };
    let state = match key.paused {
        Some((Limit::Invalid, _)) => "❌ ключ не принят Google".to_owned(),
        Some((Limit::Denied, t)) => format!("⛔ доступ запрещён{}", until(t)),
        Some((limit, t)) => format!("⏸ {}{}", limit.text(), until(t)),
        None if key.models.is_empty() => "✅ работает".to_owned(),
        None => {
            let models: Vec<String> = key
                .models
                .iter()
                .map(|(model, limit, t)| format!("{}: {}{}", esc(model), limit.text(), until(*t)))
                .collect();
            format!("✅ · {}", models.join(", "))
        }
    };
    format!("<code>{}</code> {state}", esc(&key.mask))
}

/// How to add a key: the button (the key passes through Telegram) or over SSH.
pub const ADD_KEY_HELP: &str = "Ключ бесплатно выдаёт Google AI Studio (aistudio.google.com → Get API key). \
Добавить — «🔑 Добавить ключ» в /admin → «узнай», или по SSH, минуя Telegram:\n\
<code>/data/opt/soundiya-tg/soundiya-tg gemini add</code>\n\
Лимиты считаются на проект Google: ключи разных проектов складываются, одного — нет.";

/// "🔑 Добавить ключ": the owner's next message is the key.
pub fn ask_add_key() -> (String, Value) {
    (
        "🔑 <b>Пришли ключ Gemini следующим сообщением</b> (AIza…).\n\
         Я сразу удалю его из чата, проверю у Google и сохраню на колонке; показываю только конец ключа.\n\
         Ключ бесплатно: aistudio.google.com → Get API key.\n\n\
         ⚠️ Ключ пройдёт через Telegram. Без этого — по SSH: \
         <code>/data/opt/soundiya-tg/soundiya-tg gemini add</code>"
            .into(),
        json!({"inline_keyboard": [[button("✖ Отмена", "x:ai")]]}),
    )
}

/// The "Алиса, узнай …" menu. `problem`: why questions do not reach the bot (an old soundiya).
pub fn ask_menu(
    settings: &Settings,
    keys: &[KeyStatus],
    key_error: Option<&str>,
    problem: Option<&str>,
    offset: i64,
) -> (String, Value) {
    let mut text = String::from(
        "🧠 <b>«Алиса, узнай …»</b>\n\
         Вопрос уходит в Gemini, ответ звучит из колонки. Погоду, курсы, пробки, новости и таймеры \
         Алиса отвечает сама.\n\n",
    );
    text += &format!(
        "Состояние: {}\nГолос: {}\nКопия вопросов и ответов в Telegram: {}\n",
        if settings.on {
            "включено"
        } else {
            "выключено"
        },
        esc(&ask::voice_name(&settings.voice)),
        if settings.copy { "вкл" } else { "выкл" }
    );
    if let Some(problem) = problem {
        text += &format!("\n⚠️ {}\n", esc(problem));
    }
    text += "\n<b>Ключи Gemini</b>\n";
    if let Some(error) = key_error {
        text += &format!("⚠️ {}\n", esc(error));
    }
    if keys.is_empty() {
        text += "Ключей нет — без ключа не заработает.\n";
    } else {
        for (i, key) in keys.iter().enumerate() {
            text += &format!("{}. {}\n", i + 1, key_line(key, offset));
        }
    }
    text += "\n";
    text += ADD_KEY_HELP;
    let mut rows = vec![
        json!([button(
            if settings.on {
                "⏹ Выключить"
            } else {
                "▶️ Включить"
            },
            "x:aio"
        )]),
        json!([button(
            &format!("🗣 Голос: {} ▸", ask::voice_name(&settings.voice)),
            "x:aiv"
        )]),
        json!([button(
            if settings.copy {
                "📨 Копия в Telegram: вкл"
            } else {
                "📨 Копия в Telegram: выкл"
            },
            "x:aic"
        )]),
        json!([button("🔊 Проверить голос", "x:ait")]),
        json!([button(
            &format!(
                "💬 Разговор с {}: {} ▸",
                ask::instrumental(&settings.name),
                if settings.talk { "вкл" } else { "выкл" }
            ),
            "x:ach"
        )]),
    ];
    let add = button("🔑 Добавить ключ", "x:aka");
    rows.push(if keys.is_empty() {
        json!([add])
    } else {
        json!([
            add,
            button(&format!("🗑 Удалить ({}) ▸", keys.len()), "x:aik")
        ])
    });
    rows.push(json!([button("⬅️ Назад", "x:home")]));
    (text, json!({"inline_keyboard": rows}))
}

pub fn ask_voices(settings: &Settings) -> (String, Value) {
    let mut text = String::from(
        "🗣 <b>Голос ответов</b>\n\n\
         <b>Алиса</b> — её голос; ответ короче, до 300 символов.\n",
    );
    for voice in ask::VOICES {
        text += &format!("<b>{}</b> — {}\n", esc(voice.name), esc(voice.note));
    }
    text += "\nРусские голоса есть у Gemini 4 Live; если её лимит кончился, похожий голос возьмёт следующая модель.";
    let mark = |id: &str| if settings.voice == id { "✅ " } else { "" };
    let mut rows = vec![json!([button(
        &format!("{}Алиса", mark(ask::ALICE)),
        &format!("x:aivs:{}", ask::ALICE)
    )])];
    for pair in ask::VOICES.chunks(2) {
        rows.push(json!(
            pair.iter()
                .map(|v| button(
                    &format!("{}{}", mark(v.id), v.name),
                    &format!("x:aivs:{}", v.id)
                ))
                .collect::<Vec<_>>()
        ));
    }
    rows.push(json!([button("⬅️ Назад", "x:ai")]));
    (text, json!({"inline_keyboard": rows}))
}

/// The conversation length button walks through `ask::TALK_MINUTES`.
pub fn next_talk_minutes(minutes: u16) -> u16 {
    let next = ask::TALK_MINUTES
        .iter()
        .position(|&m| m == minutes)
        .map_or(0, |i| i + 1);
    ask::TALK_MINUTES[next % ask::TALK_MINUTES.len()]
}

fn child_text(settings: &Settings) -> String {
    if settings.child_age == 0 {
        "выкл".into()
    } else {
        ask::years(settings.child_age)
    }
}

fn rules_text(rules: &str) -> String {
    match rules.lines().count() {
        0 => "нет".into(),
        1 => "1 строка".into(),
        n @ 2..=4 => format!("{n} строки"),
        n => format!("{n} строк"),
    }
}

/// Conversations with the agent: on or off, its name, character, voice, child mode, the
/// owner's rules and the length.
pub fn talk_menu(settings: &Settings, problem: Option<&str>) -> (String, Value) {
    let name = esc(&settings.name);
    let called = esc(&ask::accusative(&settings.name));
    let with = esc(&ask::instrumental(&settings.name));
    let character = ask::character(&settings.character);
    let length = ask::talk_length(settings.talk_minutes);
    let mut text = format!(
        "💬 <b>Разговор с {with}</b>\n\
         «Алиса, позови {called}» — и дальше можно говорить без «Алиса»: после каждого ответа \
         колонка сама слушает снова. Можно сразу с вопросом: «Алиса, {name}, почему небо синее?»\n\
         Закончить: «пока», «хватит» или просто промолчать. Команды («включи музыку», «выключи \
         свет») Алиса выполняет как обычно, разговор на этом заканчивается. Погоду, курсы и \
         новости по-прежнему отвечает Алиса.\n\n"
    );
    text += &format!(
        "Состояние: {}\nИмя: {name} ({}) — сменить: /askname Имя\nГолос: {}\nХарактер: {}\n\
         Детский режим: {}\nСвои правила: {}\nРазговор: {length}\n",
        if settings.talk {
            "включён"
        } else {
            "выключен"
        },
        pronoun(settings.she),
        esc(&ask::voice_name(settings.agent_voice())),
        esc(character.title(settings.she)),
        child_text(settings),
        rules_text(&settings.rules),
    );
    if let Some(problem) = problem {
        text += &format!("\n⚠️ {}\n", esc(problem));
    }
    let rows = vec![
        json!([button(
            if settings.talk {
                "⏹ Выключить"
            } else {
                "▶️ Включить"
            },
            "x:acho"
        )]),
        json!([button(
            &format!("👤 {} · {} ▸", settings.name, pronoun(settings.she)),
            "x:achg"
        )]),
        json!([
            button("🎭 Характер ▸", "x:achc"),
            button("🗣 Голос ▸", "x:achv")
        ]),
        json!([
            button("👶 Детский режим ▸", "x:acha"),
            button("📝 Свои правила ▸", "x:achr")
        ]),
        json!([
            button(&format!("📜 Что знает {}", settings.name), "x:achp"),
            button("🔊 Проверить голос", "x:acht")
        ]),
        json!([
            button(&format!("⏱ {}", capitalized(&length)), "x:achm"),
            button("⬅️ Назад", "x:ai")
        ]),
    ];
    (text, json!({"inline_keyboard": rows}))
}

fn pronoun(she: bool) -> &'static str {
    if she { "она" } else { "он" }
}

/// He or she: how the agent speaks of itself, and which characters it gets.
pub fn talk_gender(settings: &Settings) -> (String, Value) {
    let name = esc(&settings.name);
    let friend = ask::character("friend");
    let text = format!(
        "👤 <b>{name}: он или она</b>\n\n\
         В каком роде {name} говорит о себе («я рад» или «я рада») и каким будет характер: \
         «{}» или «{}».\n\nИмя меняется командой /askname Имя.",
        esc(friend.title(false)),
        esc(friend.title(true)),
    );
    let mark = |she: bool| if settings.she == she { "✅ " } else { "" };
    let rows = vec![
        json!([
            button(&format!("{}Он", mark(false)), "x:achgs:he"),
            button(&format!("{}Она", mark(true)), "x:achgs:she")
        ]),
        json!([button("⬅️ Назад", "x:ach")]),
    ];
    (text, json!({"inline_keyboard": rows}))
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_default()
}

/// The agent's character.
pub fn talk_characters(settings: &Settings) -> (String, Value) {
    let mut text = format!("🎭 <b>Характер: {}</b>\n\n", esc(&settings.name));
    for character in ask::CHARACTERS {
        text += &format!(
            "<b>{}</b> — {}\n",
            esc(character.title(settings.she)),
            esc(character.note)
        );
    }
    text += "\nДетский режим и запреты действуют при любом характере.";
    let current = ask::character(&settings.character).id;
    let mut rows = Vec::new();
    for pair in ask::CHARACTERS.chunks(2) {
        rows.push(json!(
            pair.iter()
                .map(|c| button(
                    &format!(
                        "{}{}",
                        if c.id == current { "✅ " } else { "" },
                        c.title(settings.she)
                    ),
                    &format!("x:achcs:{}", c.id)
                ))
                .collect::<Vec<_>>()
        ));
    }
    rows.push(json!([button("⬅️ Назад", "x:ach")]));
    (text, json!({"inline_keyboard": rows}))
}

/// The owner's own rules; `waiting`: the next message from the owner becomes them.
pub fn talk_rules(settings: &Settings, waiting: bool) -> (String, Value) {
    let name = esc(&settings.name);
    let mut text = format!(
        "📝 <b>Свои правила</b>\n\
         Добавляются к характеру — то, что {name} {} знать и учитывать. Например: \
         «Ребёнка зовут Олег, он любит поезда и космос. Хвали за интересные вопросы.»\n\
         Детский режим и запреты они не отменяют.\n\n",
        if settings.she { "должна" } else { "должен" }
    );
    text += &if settings.rules.is_empty() {
        "Сейчас: нет.".to_owned()
    } else {
        format!("Сейчас:\n<i>{}</i>", esc(&settings.rules))
    };
    let rows = if waiting {
        text += &format!(
            "\n\n✏️ Пришли новые правила одним сообщением (до {} знаков).",
            ask::MAX_RULES_CHARS
        );
        vec![json!([button("✖️ Отмена", "x:achr")])]
    } else {
        let mut row = vec![button("✏️ Изменить", "x:achre")];
        if !settings.rules.is_empty() {
            row.push(button("🗑 Очистить", "x:achrc"));
        }
        row.push(button("⬅️ Назад", "x:ach"));
        vec![json!(row)]
    };
    (text, json!({"inline_keyboard": rows}))
}

/// The agent's instructions as Gemini gets them.
pub fn talk_prompt(settings: &Settings) -> (String, Value) {
    let text = format!(
        "📜 <b>Что знает {}</b> — инструкция для Gemini перед каждой фразой:\n\n<i>{}</i>",
        esc(&settings.name),
        esc(&settings.agent_instructions())
    );
    (
        text,
        json!({"inline_keyboard": [[button("⬅️ Назад", "x:ach")]]}),
    )
}

/// The agent's voice: Gemini voices only (listening again needs a spoken answer).
pub fn talk_voices(settings: &Settings) -> (String, Value) {
    let mut text = format!("🗣 <b>Голос: {}</b>\n\n", esc(&settings.name));
    for voice in ask::VOICES {
        text += &format!("<b>{}</b> — {}\n", esc(voice.name), esc(voice.note));
    }
    text += "\nГолоса Алисы здесь нет: после её ответа колонка не может слушать сама.";
    let current = settings.agent_voice();
    let mut rows = Vec::new();
    for pair in ask::VOICES.chunks(2) {
        rows.push(json!(
            pair.iter()
                .map(|v| button(
                    &format!("{}{}", if v.id == current { "✅ " } else { "" }, v.name),
                    &format!("x:achvs:{}", v.id)
                ))
                .collect::<Vec<_>>()
        ));
    }
    rows.push(json!([button("⬅️ Назад", "x:ach")]));
    (text, json!({"inline_keyboard": rows}))
}

/// Child mode: off, or the child's age.
pub fn talk_ages(settings: &Settings) -> (String, Value) {
    let text = "👶 <b>Детский режим</b>\n\n\
                Собеседник говорит с ребёнком на его языке: просто, коротко и по-доброму, иногда \
                сам задаёт вопрос. Без страшного и жестокого; про взрослые и опасные вещи \
                советует спросить маму или папу, личных данных не спрашивает.\n\n\
                Сколько лет ребёнку?"
        .to_owned();
    let mark = |age: u8| {
        if settings.child_age == age {
            "✅ "
        } else {
            ""
        }
    };
    let mut rows = vec![json!([button(
        &format!("{}Выключен", mark(0)),
        "x:achas:0"
    )])];
    let ages: Vec<u8> = ask::CHILD_AGES.collect();
    for chunk in ages.chunks(5) {
        rows.push(json!(
            chunk
                .iter()
                .map(|&age| button(&format!("{}{age}", mark(age)), &format!("x:achas:{age}")))
                .collect::<Vec<_>>()
        ));
    }
    rows.push(json!([button("⬅️ Назад", "x:ach")]));
    (text, json!({"inline_keyboard": rows}))
}

/// Which key to remove; the buttons carry the key's place and its last four characters, so a
/// list changed over SSH meanwhile does not remove the wrong one.
pub fn ask_keys(keys: &[KeyStatus]) -> (String, Value) {
    let mut rows: Vec<Value> = keys
        .iter()
        .enumerate()
        .map(|(i, key)| {
            json!([button(
                &format!("🗑 {}. {}", i + 1, key.mask),
                &format!("x:aikd:{}:{}", i + 1, tail(&key.mask))
            )])
        })
        .collect();
    rows.push(json!([button("⬅️ Назад", "x:ai")]));
    (
        "🔑 <b>Какой ключ удалить?</b>".into(),
        json!({"inline_keyboard": rows}),
    )
}

fn tail(mask: &str) -> String {
    mask.trim_start_matches('…').to_owned()
}

/// The key a remove button means, if the list still has it there: its place, from 1.
pub fn key_at(keys: &[KeyStatus], arg: &str) -> Option<usize> {
    let (number, last) = arg.split_once(':')?;
    let number: usize = number.parse().ok()?;
    let key = keys.get(number.checked_sub(1)?)?;
    (tail(&key.mask) == last).then_some(number)
}

pub fn ask_confirm_remove(keys: &[KeyStatus], arg: &str) -> Option<(String, Value)> {
    let number = key_at(keys, arg)?;
    let key = &keys[number - 1];
    Some((
        format!(
            "Удалить ключ {number}. <code>{}</code> с колонки?",
            esc(&key.mask)
        ),
        json!({"inline_keyboard": [[
            button("🗑 Да, удалить", &format!("x:aikD:{arg}")),
            button("Отмена", "x:aik"),
        ]]}),
    ))
}

fn short_mode(mode: VoiceFrom) -> &'static str {
    match mode {
        VoiceFrom::Owners => "отмеченным",
        VoiceFrom::All => "всем",
        VoiceFrom::Off => "выкл",
    }
}

pub fn list(access: &Access, owners: &[i64], mode: VoiceFrom) -> (String, Value) {
    let mut text = String::from("👥 <b>Слушатели</b>\n\nВладельцы: ");
    text += &owners
        .iter()
        .map(|id| format!("<code>{id}</code>"))
        .collect::<Vec<_>>()
        .join(", ");
    if access.listeners.is_empty() {
        text += "\n\nСлушателей нет. Кто напишет боту — тебе придёт запрос с кнопками \
                 (или /allow ID имя).";
    } else {
        text += "\n\nНажми на имя — права и удаление.\n🎙 — голосовые, 🔕 — без уведомлений";
    }
    let mut rows: Vec<Value> = access
        .listeners
        .iter()
        .map(|l| {
            let mut label = format!("👤 {}", l.name);
            if listener_voice(l, mode) {
                label += " · 🎙";
            }
            if access.muted.contains(&l.id) {
                label += " · 🔕";
            }
            json!([button(&label, &format!("x:l:{}", l.id))])
        })
        .collect();
    rows.push(json!([button("⬅️ Назад", "x:home")]));
    (text, json!({"inline_keyboard": rows}))
}

/// The listener's voice button: flips what this listener may do now and keeps everyone else
/// as they are. Under «всем» or «выкл» the marks are set to what they mean there and the mode
/// becomes «отмеченным», where a mark is what counts. Returns the new state, or None if the
/// listener is gone.
pub fn toggle_voice(access: &mut Access, mode: VoiceFrom, id: i64) -> Option<bool> {
    if !access.contains(id) {
        return None;
    }
    if mode != VoiceFrom::Owners {
        for l in &mut access.listeners {
            l.voice = listener_voice(l, mode);
        }
        access.voice_from = Some(VoiceFrom::Owners);
    }
    let l = access.listeners.iter_mut().find(|l| l.id == id)?;
    l.voice = !l.voice;
    Some(l.voice)
}

pub fn listener(access: &Access, mode: VoiceFrom, id: i64) -> Option<(String, Value)> {
    let l = access.listeners.iter().find(|l| l.id == id)?;
    let muted = access.muted.contains(&id);
    let allowed = listener_voice(l, mode);
    let voice_line = match mode {
        VoiceFrom::All => "✅ разрешены (сейчас всем)",
        VoiceFrom::Off => "⛔ выключены для всех",
        VoiceFrom::Owners if allowed => "✅ разрешены",
        VoiceFrom::Owners => "⛔ нельзя",
    };
    let text = format!(
        "👤 <b>{}</b> — <code>{id}</code>\n\n\
         🎵 Музыка: управляет\n\
         🎙 Голосовые на колонку: {voice_line}\n\
         🔔 Уведомления о треках: {}",
        esc(&l.name),
        if muted {
            "выключены"
        } else {
            "включены"
        }
    );
    let keyboard = json!({"inline_keyboard": [
        [button(
            if allowed { "🎙 Голосовые: ✅ разрешены" } else { "🎙 Голосовые: ⛔ нельзя" },
            &format!("x:v:{id}"),
        )],
        [button(
            if muted { "🔕 Уведомления: выкл" } else { "🔔 Уведомления: вкл" },
            &format!("x:n:{id}"),
        )],
        [button("🗑 Забрать доступ", &format!("x:d:{id}"))],
        [button("⬅️ К списку", "x:list")],
    ]});
    Some((text, keyboard))
}

pub fn confirm_remove(access: &Access, id: i64) -> Option<(String, Value)> {
    let l = access.listeners.iter().find(|l| l.id == id)?;
    let text = format!(
        "🗑 Забрать доступ у <b>{}</b>?\nМузыкой и голосовыми он больше управлять не сможет.",
        esc(&l.name)
    );
    let keyboard = json!({"inline_keyboard": [[
        button("✅ Да, забрать", &format!("x:D:{id}")),
        button("↩️ Нет", &format!("x:l:{id}")),
    ]]});
    Some((text, keyboard))
}

/// The voice volume after a −/+ press, within the `/voicevol` range.
pub fn step_volume(now: u16, up: bool) -> u16 {
    let next = if up {
        now.saturating_add(VOLUME_STEP)
    } else {
        now.saturating_sub(VOLUME_STEP)
    };
    next.clamp(voice::VOLUME_MIN, voice::VOLUME_MAX)
}

#[cfg(test)]
mod tests {

    #[test]
    fn the_youtube_menu_follows_the_sign_in() {
        let datas_of = |keyboard: &Value| -> Vec<String> {
            keyboard["inline_keyboard"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|row| row.as_array().unwrap().clone())
                .map(|b| b["callback_data"].as_str().unwrap().to_owned())
                .collect()
        };
        let out = YouTubeStatus::default();
        let (text, keyboard) = youtube_menu(Ok(&out));
        assert!(text.contains("вход не выполнен") && text.contains("«ютуб Сплин»"));
        assert_eq!(datas_of(&keyboard), ["x:ytl", "x:home"]);
        let waiting = YouTubeStatus {
            code: "ABCD-EFGH".into(),
            url: "https://www.google.com/device".into(),
            expires_in: 1790,
            ..YouTubeStatus::default()
        };
        let (text, keyboard) = youtube_menu(Ok(&waiting));
        assert!(
            text.contains("https://www.google.com/device")
                && text.contains("<code>ABCD-EFGH</code>")
        );
        assert!(text.contains("ещё 30 мин"));
        assert_eq!(datas_of(&keyboard), ["x:yt", "x:ytl", "x:home"]);
        let signed: YouTubeStatus = serde_json::from_str(
            r#"{"signed_in":true,"name":"Олег <3","code":"","url":"","expires_in":0,"error":""}"#,
        )
        .unwrap();
        assert_eq!(
            signed.history, None,
            "an older soundiya says nothing of the watch history"
        );
        let (text, keyboard) = youtube_menu(Ok(&signed));
        assert!(text.contains("Аккаунт: <b>Олег &lt;3</b> — вход выполнен"));
        assert_eq!(datas_of(&keyboard), ["x:ytp", "x:ytx", "x:home"]);
        let failed = YouTubeStatus {
            error: "the code expired".into(),
            ..YouTubeStatus::default()
        };
        assert!(
            youtube_menu(Ok(&failed))
                .0
                .contains("Прошлый вход не удался: the code expired")
        );
        let (text, keyboard) = youtube_menu(Err(
            "Эта soundiya не знает YouTube — обновите её (/updates)",
        ));
        assert!(text.contains("не знает YouTube"));
        assert_eq!(datas_of(&keyboard), ["x:home"]);
    }

    #[test]
    fn the_conversation_menu_has_its_settings() {
        let settings = Settings {
            talk: true,
            child_age: 5,
            ..Settings::default()
        };
        let (text, keyboard) = talk_menu(&settings, None);
        assert!(text.contains("«Алиса, позови Витю»"));
        assert!(text.contains("Разговор с Витей"));
        assert!(text.contains("Детский режим: 5 лет"));
        assert!(text.contains("/askname"));
        assert!(text.contains("Характер: Добрый друг") && text.contains("Свои правила: нет"));
        assert!(text.contains("Разговор: до 10 мин"));
        let datas_of = |keyboard: &Value| -> Vec<String> {
            keyboard["inline_keyboard"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|row| row.as_array().unwrap().clone())
                .map(|b| b["callback_data"].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(
            datas_of(&keyboard),
            [
                "x:acho", "x:achg", "x:achc", "x:achv", "x:acha", "x:achr", "x:achp", "x:acht",
                "x:achm", "x:ai"
            ]
        );
        assert!(text.contains("Имя: Витя (он)") && keyboard.to_string().contains("👤 Витя · он ▸"));
        // A she: her name, her characters, her words.
        let vika = Settings {
            name: "Вика".to_owned(),
            she: true,
            ..settings.clone()
        };
        let (text, keyboard) = talk_menu(&vika, None);
        assert!(text.contains("«Алиса, позови Вику»") && text.contains("Разговор с Викой"));
        assert!(text.contains("Имя: Вика (она)") && text.contains("Характер: Добрая подруга"));
        assert!(keyboard.to_string().contains("👤 Вика · она ▸"));
        let (text, keyboard) = talk_gender(&vika);
        assert!(text.contains("«я рада»") && text.contains("/askname"));
        assert_eq!(datas_of(&keyboard), ["x:achgs:he", "x:achgs:she", "x:ach"]);
        assert!(keyboard.to_string().contains("✅ Она") && !keyboard.to_string().contains("✅ Он\""));
        assert!(talk_characters(&vika).1.to_string().contains("✅ Добрая подруга"));
        assert!(talk_rules(&vika, false).0.contains("Вика должна знать"));
        assert!(talk_rules(&settings, false).0.contains("Витя должен знать"));
        // The agent's voices are Gemini's only; ages from 3 to 12 and off.
        let (_, voices) = talk_voices(&settings);
        let voices = voices.to_string();
        assert!(voices.contains("✅ Консьерж") && !voices.contains("alice"));
        let (_, ages) = talk_ages(&settings);
        let ages = ages.to_string();
        assert!(ages.contains("x:achas:0") && ages.contains("x:achas:12") && ages.contains("✅ 5"));
        assert!(!ages.contains("x:achas:13"));
        assert_eq!(next_talk_minutes(10), 15);
        assert_eq!(next_talk_minutes(30), 60);
        assert_eq!(next_talk_minutes(120), 0);
        assert_eq!(next_talk_minutes(0), 5);
        assert_eq!(next_talk_minutes(7), 5);
        let endless = Settings {
            talk_minutes: 0,
            ..settings.clone()
        };
        let (text, keyboard) = talk_menu(&endless, None);
        assert!(text.contains("Разговор: без ограничения"));
        assert!(keyboard.to_string().contains("⏱ Без ограничения"));
        // Characters, rules, the instructions.
        let (_, characters) = talk_characters(&settings);
        let characters = characters.to_string();
        assert!(characters.contains("✅ Добрый друг") && characters.contains("x:achcs:calm"));
        let (text, keyboard) = talk_rules(&settings, false);
        assert!(text.contains("Сейчас: нет."));
        assert!(
            !keyboard.to_string().contains("x:achrc"),
            "nothing to clear"
        );
        let ruled = Settings {
            rules: "Ребёнка зовут Олег.\nОн любит <поезда>.".into(),
            ..settings.clone()
        };
        let (text, keyboard) = talk_rules(&ruled, false);
        assert!(text.contains("Ребёнка зовут Олег.\nОн любит &lt;поезда&gt;."));
        assert!(keyboard.to_string().contains("x:achrc"));
        assert!(talk_menu(&ruled, None).0.contains("Свои правила: 2 строки"));
        let (text, keyboard) = talk_rules(&ruled, true);
        assert!(text.contains("Пришли новые правила одним сообщением"));
        assert_eq!(
            keyboard.to_string(),
            json!({"inline_keyboard": [[button("✖️ Отмена", "x:achr")]]}).to_string()
        );
        let (text, _) = talk_prompt(&ruled);
        assert!(text.contains("Твоему собеседнику 5 лет") && text.contains("Правила от родителей"));
        assert!(text.contains("&lt;поезда&gt;"));
        // The "узнай" menu leads to it.
        let (_, keyboard) = ask_menu(&settings, &[], None, None, 0);
        assert!(keyboard.to_string().contains("x:ach\""));
    }

    use super::*;

    fn access() -> Access {
        let mut a = Access::default();
        a.add(77, "Друг");
        a.add(88, "Сосед");
        a.listeners[0].voice = true;
        a.set_muted(88, true);
        a
    }

    fn datas(keyboard: &Value) -> Vec<String> {
        keyboard["inline_keyboard"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|row| row.as_array().unwrap().iter())
            .map(|b| b["callback_data"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn modes_cycle_and_decide_for_listeners() {
        let a = access();
        let (friend, neighbour) = (&a.listeners[0], &a.listeners[1]);
        assert!(listener_voice(friend, VoiceFrom::Owners));
        assert!(!listener_voice(neighbour, VoiceFrom::Owners));
        assert!(listener_voice(neighbour, VoiceFrom::All));
        assert!(!listener_voice(friend, VoiceFrom::Off));
        let mut mode = VoiceFrom::Owners;
        for _ in 0..3 {
            mode = next_mode(mode);
        }
        assert_eq!(mode, VoiceFrom::Owners);
    }

    #[test]
    fn the_time_zone_is_chosen_from_the_list() {
        // 2026-12-14 10:40 UTC.
        let now = 1_797_206_400 + 10 * 3600 + 40 * 60;
        assert_eq!(
            time_state(Some("berlin"), now),
            "11:40, Берлин, Париж, Варшава (UTC+1)"
        );
        // An unknown zone is the speaker's own clock.
        assert!(time_state(Some("../x"), now).contains("как на часах колонки"));
        let (text, keyboard) = zones_menu(Some("berlin"), now);
        assert!(text.contains("Сейчас: 11:40, Берлин"));
        let data = datas(&keyboard);
        assert_eq!(data.len(), clock::ZONES.len() + 2);
        assert_eq!(
            (data[1].as_str(), data[data.len() - 2].as_str()),
            ("x:tzs:berlin", "x:tzs:-")
        );
        assert_eq!(data.last().unwrap(), "x:home");
        let labels = keyboard["inline_keyboard"].to_string();
        assert!(labels.contains("✅ Берлин, Париж, Варшава · UTC+1"));
        assert!(labels.contains("Москва, Минск, Стамбул · UTC+3"));
        assert!(data.iter().all(|d| d.len() <= 64));
        let (_, keyboard) = zones_menu(None, now);
        assert!(
            keyboard["inline_keyboard"]
                .to_string()
                .contains("✅ Как на часах колонки")
        );
    }

    #[test]
    fn views_link_to_each_other() {
        let a = access();
        let (text, keyboard) = home(&a, VoiceFrom::Owners, None);
        assert!(text.contains("Слушателей: 2") && text.contains("100 %"));
        assert_eq!(
            datas(&keyboard),
            [
                "x:list", "x:vm", "x:vv:-", "x:home", "x:vv:+", "x:sm", "x:ai", "x:yt", "x:pn",
                "x:tz", "x:upd"
            ]
        );
        assert!(text.contains("🕐 Время: ") && text.contains("как на часах колонки"));
        assert!(text.contains("передай …»: выключено"));
        assert!(text.contains("узнай …»: выключено"));
        assert!(text.contains("Веб-панель: выключена"));
        let panel = Some(("http://192.168.1.5:8765".to_owned(), "123456".to_owned()));
        let (text, keyboard) = home(&a, VoiceFrom::Owners, panel);
        assert!(text.contains("http://192.168.1.5:8765 · PIN <tg-spoiler>123456</tg-spoiler>"));
        assert_eq!(
            datas(&keyboard)[7..],
            ["x:yt", "x:pn", "x:pin", "x:tz", "x:upd"]
        );

        let (text, keyboard) = list(&a, &[42], VoiceFrom::Owners);
        assert!(text.contains("<code>42</code>"));
        assert_eq!(datas(&keyboard), ["x:l:77", "x:l:88", "x:home"]);
        let labels = keyboard["inline_keyboard"].to_string();
        assert!(labels.contains("Друг · 🎙") && labels.contains("Сосед · 🔕"));

        let (text, keyboard) = listener(&a, VoiceFrom::Owners, 88).unwrap();
        assert!(text.contains("⛔ нельзя") && text.contains("выключены"));
        assert_eq!(datas(&keyboard), ["x:v:88", "x:n:88", "x:d:88", "x:list"]);
        assert!(listener(&a, VoiceFrom::Owners, 5).is_none());

        let (_, keyboard) = confirm_remove(&a, 77).unwrap();
        assert_eq!(datas(&keyboard), ["x:D:77", "x:l:77"]);
    }

    #[test]
    fn the_listener_button_always_does_what_it_says() {
        // «отмеченным»: only this listener's mark flips.
        let mut a = access();
        assert_eq!(toggle_voice(&mut a, VoiceFrom::Owners, 88), Some(true));
        assert!(a.listeners.iter().all(|l| l.voice));
        assert_eq!(a.voice_from, None);
        // «всем»: everyone keeps voice except the one pressed; the mode becomes «отмеченным».
        let mut a = access();
        assert_eq!(toggle_voice(&mut a, VoiceFrom::All, 77), Some(false));
        assert_eq!(a.voice_from, Some(VoiceFrom::Owners));
        assert!(!a.listeners[0].voice && a.listeners[1].voice);
        // «выкл»: nobody but the one pressed.
        let mut a = access();
        assert_eq!(toggle_voice(&mut a, VoiceFrom::Off, 88), Some(true));
        assert_eq!(a.voice_from, Some(VoiceFrom::Owners));
        assert!(!a.listeners[0].voice && a.listeners[1].voice);
        // The page shows what is allowed now, not the stored mark.
        let a = access();
        let (_, keyboard) = listener(&a, VoiceFrom::All, 88).unwrap();
        assert!(keyboard.to_string().contains("✅ разрешены"));
        let mut a = access();
        assert_eq!(toggle_voice(&mut a, VoiceFrom::All, 5), None);
        assert_eq!(a.voice_from, None);
    }

    #[test]
    fn the_ask_menu_shows_keys_and_their_limits() {
        let settings = Settings {
            on: true,
            ..Settings::default()
        };
        let keys = vec![
            KeyStatus {
                mask: "…aa01".into(),
                paused: None,
                models: vec![],
            },
            KeyStatus {
                mask: "…bb02".into(),
                paused: Some((Limit::Invalid, u64::MAX)),
                models: vec![],
            },
            KeyStatus {
                mask: "…cc03".into(),
                paused: None,
                models: vec![("gemini-4-live".into(), Limit::Day, 1_765_526_400)],
            },
        ];
        let (text, keyboard) = ask_menu(&settings, &keys, None, Some("старая soundiya"), 3600);
        assert!(text.contains("<code>…aa01</code> ✅ работает"));
        assert!(text.contains("❌ ключ не принят"));
        assert!(text.contains("gemini-4-live: лимит на сегодня до 09:00"));
        assert!(text.contains("⚠️ старая soundiya"));
        assert!(text.contains("gemini add"));
        let data = datas(&keyboard);
        for wanted in [
            "x:aio", "x:aiv", "x:aic", "x:ait", "x:aka", "x:aik", "x:home",
        ] {
            assert!(data.contains(&wanted.to_owned()), "{wanted}");
        }
        let (text, keyboard) = ask_menu(&Settings::default(), &[], None, None, 0);
        assert!(text.contains("Ключей нет"));
        assert!(!datas(&keyboard).contains(&"x:aik".to_owned()));
        assert!(
            datas(&keyboard).contains(&"x:aka".to_owned()),
            "a key can be added"
        );
        let (text, keyboard) = ask_add_key();
        assert!(text.contains("следующим сообщением") && text.contains("gemini add"));
        assert_eq!(datas(&keyboard), ["x:ai"]);
        // Every button fits Telegram's 64 bytes.
        let (_, voices) = ask_voices(&settings);
        let (_, removal) = ask_keys(&keys);
        for data in datas(&voices).into_iter().chain(datas(&removal)) {
            assert!(data.len() <= 64, "{data}");
        }
        assert!(datas(&voices).contains(&"x:aivs:alice".to_owned()));
        assert!(datas(&removal).contains(&"x:aikd:2:bb02".to_owned()));
    }

    #[test]
    fn a_remove_button_finds_only_the_key_it_was_made_for() {
        let keys = vec![
            KeyStatus {
                mask: "…aa01".into(),
                paused: None,
                models: vec![],
            },
            KeyStatus {
                mask: "…bb02".into(),
                paused: None,
                models: vec![],
            },
        ];
        assert_eq!(key_at(&keys, "2:bb02"), Some(2));
        assert_eq!(key_at(&keys, "2:aa01"), None);
        assert_eq!(key_at(&keys, "3:cc03"), None);
        assert_eq!(key_at(&keys, "0:aa01"), None);
        assert_eq!(key_at(&keys, "x"), None);
        assert!(
            ask_confirm_remove(&keys, "1:aa01")
                .unwrap()
                .0
                .contains("…aa01")
        );
        assert!(ask_confirm_remove(&keys, "1:bb02").is_none());
    }

    #[test]
    fn names_are_escaped() {
        let mut a = Access::default();
        a.add(77, "<b>x</b>");
        let (text, _) = listener(&a, VoiceFrom::All, 77).unwrap();
        assert!(text.contains("&lt;b&gt;x&lt;/b&gt;"));
    }

    #[test]
    fn volume_steps_stay_in_range() {
        assert_eq!(step_volume(100, true), 125);
        assert_eq!(step_volume(390, true), 400);
        assert_eq!(step_volume(60, false), 50);
        assert_eq!(step_volume(50, false), 50);
    }
}
