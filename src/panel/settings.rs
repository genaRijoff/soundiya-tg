//! The Gemini settings on the panel: "Алиса, узнай" and the conversation with the agent. The
//! same choices and checks as the bot's menus; a change is taken whole or not at all.
use crate::ask::{self, Settings};
use serde::Deserialize;
use serde_json::{Value, json};

/// What the page may change; fields left out stay as they are.
#[derive(Deserialize, Default, Debug)]
#[serde(deny_unknown_fields)]
pub struct Change {
    #[serde(default)]
    talk: Option<TalkChange>,
    #[serde(default)]
    ask: Option<AskChange>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(deny_unknown_fields)]
struct TalkChange {
    on: Option<bool>,
    name: Option<String>,
    she: Option<bool>,
    voice: Option<String>,
    character: Option<String>,
    child_age: Option<u8>,
    minutes: Option<u16>,
    rules: Option<String>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(deny_unknown_fields)]
struct AskChange {
    on: Option<bool>,
    voice: Option<String>,
    copy: Option<bool>,
}

/// Applies `change` to `settings` if every part of it is valid; otherwise says what is not
/// and leaves `settings` as they were.
pub fn apply(settings: &mut Settings, change: &Change) -> Result<(), String> {
    let mut new = settings.clone();
    if let Some(talk) = &change.talk {
        if let Some(on) = talk.on {
            new.talk = on;
        }
        if let Some(name) = &talk.name {
            new.name = ask::agent_name(name)
                .ok_or("имя — одно слово из букв, от 2 до 20, например Витя или Вика")?;
        }
        if let Some(she) = talk.she {
            new.she = she;
        }
        if let Some(voice) = &talk.voice {
            if !ask::VOICES.iter().any(|v| v.id == voice) {
                return Err("нет такого голоса".into());
            }
            new.talk_voice = voice.clone();
        }
        if let Some(character) = &talk.character {
            if !ask::CHARACTERS.iter().any(|c| c.id == character) {
                return Err("нет такого характера".into());
            }
            new.character = character.clone();
        }
        if let Some(age) = talk.child_age {
            if age != 0 && !ask::CHILD_AGES.contains(&age) {
                return Err("возраст ребёнка — от 3 до 12 лет или выключено".into());
            }
            new.child_age = age;
        }
        if let Some(minutes) = talk.minutes {
            if !ask::TALK_MINUTES.contains(&minutes) {
                return Err("нет такой длины разговора".into());
            }
            new.talk_minutes = minutes;
        }
        if let Some(rules) = &talk.rules {
            new.rules = ask::clean_rules(rules);
        }
    }
    if let Some(change) = &change.ask {
        if let Some(on) = change.on {
            new.on = on;
        }
        if let Some(voice) = &change.voice {
            if voice != ask::ALICE && !ask::VOICES.iter().any(|v| v.id == voice) {
                return Err("нет такого голоса".into());
            }
            new.voice = voice.clone();
        }
        if let Some(copy) = change.copy {
            new.copy = copy;
        }
    }
    *settings = new;
    Ok(())
}

/// What holds a key back, for the panel: "ok", "paused" or "bad", and in words.
pub fn key_state(key: &ask::keys::KeyStatus, offset: i64) -> (&'static str, String) {
    use ask::keys::Limit;
    let until = |t: u64| {
        if t == u64::MAX {
            String::new()
        } else {
            format!(" до {}", ask::clock::local_clock(t, offset))
        }
    };
    match key.paused {
        Some((Limit::Invalid, _)) => ("bad", "ключ не принят Google".into()),
        Some((Limit::Denied, t)) => ("bad", format!("доступ запрещён{}", until(t))),
        Some((limit, t)) => ("paused", format!("{}{}", limit.text(), until(t))),
        None if key.models.is_empty() => ("ok", "работает".into()),
        None => {
            let models: Vec<String> = key
                .models
                .iter()
                .map(|(model, limit, t)| format!("{model}: {}{}", limit.text(), until(*t)))
                .collect();
            ("ok", format!("работает · {}", models.join(", ")))
        }
    }
}

/// The Gemini keys as the page sees them: how many, how many resting at a limit. Never the
/// keys themselves, not even masked: the panel speaks plain HTTP.
pub struct Keys {
    pub count: usize,
    pub paused: usize,
    pub error: Option<String>,
}

/// The settings, the choices for each, what the agent is told, and the keys' state.
pub fn view(settings: &Settings, keys: &Keys) -> Value {
    json!({
        "talk": {
            "on": settings.talk,
            "name": settings.name,
            "she": settings.she,
            "called": ask::accusative(&settings.name),
            "with": ask::instrumental(&settings.name),
            "voice": settings.agent_voice(),
            "character": ask::character(&settings.character).id,
            "child_age": settings.child_age,
            "minutes": settings.talk_minutes,
            "rules": settings.rules,
            "prompt": settings.agent_instructions(),
        },
        "ask": {
            "on": settings.on,
            "voice": settings.voice,
            "copy": settings.copy,
        },
        "choices": {
            "characters": ask::CHARACTERS.iter().map(|c| json!({
                "id": c.id, "he": c.title(false), "she": c.title(true), "note": c.note,
            })).collect::<Vec<_>>(),
            "voices": ask::VOICES.iter().map(|v| json!({"id": v.id, "name": v.name, "note": v.note}))
                .collect::<Vec<_>>(),
            "alice": ask::ALICE,
            "ages": ask::CHILD_AGES.collect::<Vec<_>>(),
            "minutes": ask::TALK_MINUTES,
            "max_rules": ask::MAX_RULES_CHARS,
        },
        "keys": {"count": keys.count, "paused": keys.paused, "error": keys.error},
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(json: &str) -> Change {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn a_valid_change_is_taken_whole() {
        let mut settings = Settings::default();
        apply(
            &mut settings,
            &change(
                r#"{"talk": {"on": true, "name": "вика", "she": true, "voice": "Kore", "character": "calm",
                    "child_age": 5, "minutes": 60, "rules": "  Ребёнка зовут Олег.\n\n\u0007 "},
                    "ask": {"on": true, "voice": "alice", "copy": true}}"#,
            ),
        )
        .unwrap();
        assert!(settings.talk && settings.she && settings.on && settings.copy);
        assert_eq!(settings.name, "Вика");
        assert_eq!((settings.talk_voice.as_str(), settings.character.as_str()), ("Kore", "calm"));
        assert_eq!((settings.child_age, settings.talk_minutes), (5, 60));
        assert_eq!(settings.rules, "Ребёнка зовут Олег.");
        assert_eq!(settings.voice, ask::ALICE);
        // Fields left out stay; an empty change changes nothing.
        apply(&mut settings, &change(r#"{"talk": {"minutes": 0}}"#)).unwrap();
        assert_eq!((settings.talk_minutes, settings.name.as_str()), (0, "Вика"));
        apply(&mut settings, &change("{}")).unwrap();
        assert_eq!(settings.talk_minutes, 0);
    }

    #[test]
    fn one_bad_field_leaves_everything_as_it_was() {
        for bad in [
            r#"{"talk": {"on": true, "name": "R2-D2"}}"#,
            r#"{"talk": {"on": true, "voice": "alice"}}"#,
            r#"{"talk": {"on": true, "character": "pirate"}}"#,
            r#"{"talk": {"on": true, "child_age": 2}}"#,
            r#"{"talk": {"on": true, "child_age": 13}}"#,
            r#"{"talk": {"on": true, "minutes": 7}}"#,
            r#"{"ask": {"on": true, "voice": "../x"}}"#,
        ] {
            let mut settings = Settings::default();
            assert!(apply(&mut settings, &change(bad)).is_err(), "{bad}");
            assert!(!settings.talk && !settings.on, "{bad}");
        }
        // Unknown fields are refused outright, not ignored.
        assert!(serde_json::from_str::<Change>(r#"{"talk": {"admin": true}}"#).is_err());
        assert!(serde_json::from_str::<Change>(r#"{"keys": []}"#).is_err());
        let mut settings = Settings::default();
        apply(&mut settings, &change(&format!(r#"{{"talk": {{"rules": "{}"}}}}"#, "я".repeat(5000)))).unwrap();
        assert_eq!(settings.rules.chars().count(), ask::MAX_RULES_CHARS);
    }

    #[test]
    fn the_view_has_the_choices_and_never_the_keys() {
        let settings = Settings {
            name: "Вика".into(),
            she: true,
            ..Settings::default()
        };
        let keys = Keys { count: 3, paused: 1, error: None };
        let view = view(&settings, &keys);
        assert_eq!(view["talk"]["called"], "Вику");
        assert!(view["talk"]["prompt"].as_str().unwrap().contains("в женском роде"));
        assert_eq!(view["choices"]["characters"][0]["she"], "Добрая подруга");
        assert_eq!(view["choices"]["ages"][0], 3);
        assert_eq!(view["keys"], json!({"count": 3, "paused": 1, "error": null}));
        assert!(!view.to_string().contains("AIza"));
    }
}
