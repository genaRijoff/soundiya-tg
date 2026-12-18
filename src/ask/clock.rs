//! Dates without a time-zone library: Gemini's daily limits reset at midnight Pacific time,
//! and the model is told the speaker's local date and time with each question. The speaker's
//! own clock often runs in UTC, so the owner may choose a time zone (`ZONES`).
use std::{
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const DAY: i64 = 86_400;

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Days since 1970-01-01 of a civil date (Howard Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// (year, month, day) of a count of days since 1970-01-01.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// 0 for Monday … 6 for Sunday.
fn weekday(days: i64) -> i64 {
    (days + 3).rem_euclid(7)
}

/// The day of the `nth` Sunday of a month (1-based).
fn nth_sunday(year: i64, month: i64, nth: i64) -> i64 {
    let first = days_from_civil(year, month, 1);
    let to_sunday = (6 - weekday(first)).rem_euclid(7);
    first + to_sunday + 7 * (nth - 1)
}

/// UTC offset of US Pacific time at `t`: summer time from the second Sunday of March, 2:00
/// local (10:00 UTC), to the first Sunday of November, 2:00 local (9:00 UTC).
fn pacific_offset(t: i64) -> i64 {
    let (year, _, _) = civil_from_days(t.div_euclid(DAY));
    let start = nth_sunday(year, 3, 2) * DAY + 10 * 3600;
    let end = nth_sunday(year, 11, 1) * DAY + 9 * 3600;
    if (start..end).contains(&t) {
        -7 * 3600
    } else {
        -8 * 3600
    }
}

/// When Gemini's daily limits reset after `t`: the next midnight in Pacific time.
pub fn next_pacific_midnight(t: u64) -> u64 {
    let t = t as i64;
    let offset = pacific_offset(t);
    let midnight_local = ((t + offset).div_euclid(DAY) + 1) * DAY;
    let mut reset = midnight_local - offset;
    // The offset changes at 2:00 local, never at midnight; this only guards against a
    // midnight that falls on the other side of a change.
    let other = pacific_offset(reset);
    if other != offset {
        reset = midnight_local - other;
    }
    reset as u64
}

/// The last Sunday of a month with 31 days.
fn last_sunday(year: i64, month: i64) -> i64 {
    let last = days_from_civil(year, month, 31);
    last - (weekday(last) + 1) % 7
}

/// The EU's summer time at `t`: from the last Sunday of March to the last Sunday of October,
/// both at 1:00 UTC (Ukraine keeps the same dates).
fn eu_summer(t: i64) -> bool {
    let (year, _, _) = civil_from_days(t.div_euclid(DAY));
    let start = last_sunday(year, 3) * DAY + 3600;
    let end = last_sunday(year, 10) * DAY + 3600;
    (start..end).contains(&t)
}

/// A time zone the owner may choose: its standard UTC offset, and whether it keeps the EU's
/// summer time.
pub struct Zone {
    pub id: &'static str,
    pub name: &'static str,
    offset: i64,
    summer: bool,
}

pub const ZONES: &[Zone] = &[
    Zone {
        id: "london",
        name: "Лондон, Лиссабон",
        offset: 0,
        summer: true,
    },
    Zone {
        id: "berlin",
        name: "Берлин, Париж, Варшава",
        offset: 3600,
        summer: true,
    },
    Zone {
        id: "kyiv",
        name: "Киев, Рига, Хельсинки",
        offset: 7200,
        summer: true,
    },
    Zone {
        id: "moscow",
        name: "Москва, Минск, Стамбул",
        offset: 10_800,
        summer: false,
    },
    Zone {
        id: "samara",
        name: "Самара, Тбилиси, Дубай",
        offset: 14_400,
        summer: false,
    },
    Zone {
        id: "yekaterinburg",
        name: "Екатеринбург, Ташкент",
        offset: 18_000,
        summer: false,
    },
    Zone {
        id: "novosibirsk",
        name: "Новосибирск, Красноярск",
        offset: 25_200,
        summer: false,
    },
    Zone {
        id: "utc",
        name: "UTC",
        offset: 0,
        summer: false,
    },
];

impl Zone {
    /// The UTC offset at `t`, seconds.
    pub fn offset_at(&self, t: u64) -> i64 {
        let summer = self.summer && eu_summer(t as i64);
        self.offset + i64::from(summer) * 3600
    }
}

pub fn zone(id: &str) -> Option<&'static Zone> {
    ZONES.iter().find(|z| z.id == id)
}

/// The zone the owner chose; the speaker's own clock when none.
static CHOSEN: Mutex<Option<&'static Zone>> = Mutex::new(None);

/// Takes the owner's choice (`access.json`); an unknown or missing id is the speaker's clock.
pub fn set_zone(id: Option<&str>) {
    *CHOSEN.lock().unwrap() = id.and_then(zone);
}

pub fn chosen_zone() -> Option<&'static Zone> {
    *CHOSEN.lock().unwrap()
}

/// "UTC+1", "UTC−3", "UTC+5:30", "UTC".
pub fn utc_label(offset: i64) -> String {
    if offset == 0 {
        return "UTC".into();
    }
    let sign = if offset < 0 { '−' } else { '+' };
    let (hours, minutes) = (offset.abs() / 3600, offset.abs() % 3600 / 60);
    if minutes == 0 {
        format!("UTC{sign}{hours}")
    } else {
        format!("UTC{sign}{hours}:{minutes:02}")
    }
}

/// The owner's UTC offset in seconds: the chosen zone's, or the speaker's own clock's.
pub fn local_offset() -> i64 {
    match chosen_zone() {
        Some(zone) => zone.offset_at(now()),
        None => station_offset(),
    }
}

/// The speaker's own UTC offset in seconds, from `date +%z` (busybox has it), asked at most
/// once an hour; UTC when it cannot be read.
pub fn station_offset() -> i64 {
    static CACHE: Mutex<Option<(Instant, i64)>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap();
    if let Some((at, offset)) = *cache
        && at.elapsed() < Duration::from_secs(3600)
    {
        return offset;
    }
    let offset = std::process::Command::new("date")
        .arg("+%z")
        .output()
        .ok()
        .and_then(|out| parse_offset(String::from_utf8_lossy(&out.stdout).trim()))
        .unwrap_or(0);
    *cache = Some((Instant::now(), offset));
    offset
}

/// "+0100" or "-0730" → seconds.
fn parse_offset(text: &str) -> Option<i64> {
    let (sign, digits) = match text.as_bytes().first()? {
        b'+' => (1, &text[1..]),
        b'-' => (-1, &text[1..]),
        _ => return None,
    };
    if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let hours: i64 = digits[..2].parse().ok()?;
    let minutes: i64 = digits[2..].parse().ok()?;
    (hours <= 14 && minutes < 60).then_some(sign * (hours * 3600 + minutes * 60))
}

/// "четверг, 11 декабря 2026, 20:15" for `t` at `offset` seconds from UTC.
pub fn spoken_date(t: u64, offset: i64) -> String {
    const WEEKDAYS: [&str; 7] = [
        "понедельник",
        "вторник",
        "среда",
        "четверг",
        "пятница",
        "суббота",
        "воскресенье",
    ];
    const MONTHS: [&str; 12] = [
        "января",
        "февраля",
        "марта",
        "апреля",
        "мая",
        "июня",
        "июля",
        "августа",
        "сентября",
        "октября",
        "ноября",
        "декабря",
    ];
    let local = t as i64 + offset;
    let days = local.div_euclid(DAY);
    let (year, month, day) = civil_from_days(days);
    let seconds = local.rem_euclid(DAY);
    format!(
        "{}, {day} {} {year}, {:02}:{:02}",
        WEEKDAYS[weekday(days) as usize],
        MONTHS[(month - 1) as usize],
        seconds / 3600,
        seconds % 3600 / 60
    )
}

/// "09:00" in local time, for "до 09:00".
pub fn local_clock(t: u64, offset: i64) -> String {
    let seconds = (t as i64 + offset).rem_euclid(DAY);
    format!("{:02}:{:02}", seconds / 3600, seconds % 3600 / 60)
}

/// "2026-12-18 07:12:04" in local time: how a line of the bot's log starts.
pub fn stamp(t: u64, offset: i64) -> String {
    let local = t as i64 + offset;
    let (year, month, day) = civil_from_days(local.div_euclid(DAY));
    let seconds = local.rem_euclid(DAY);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        seconds / 3600,
        seconds % 3600 / 60,
        seconds % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(year: i64, month: i64, day: i64, hour: i64, minute: i64) -> u64 {
        (days_from_civil(year, month, day) * DAY + hour * 3600 + minute * 60) as u64
    }

    #[test]
    fn zones_keep_the_eu_summer_time() {
        // 2026: from 29 March 1:00 UTC to 25 October 1:00 UTC.
        assert_eq!(last_sunday(2026, 3), days_from_civil(2026, 3, 29));
        assert_eq!(last_sunday(2026, 10), days_from_civil(2026, 10, 25));
        // A month that ends on a Sunday.
        assert_eq!(last_sunday(2026, 5), days_from_civil(2026, 5, 31));
        let berlin = zone("berlin").unwrap();
        assert_eq!(berlin.offset_at(utc(2026, 12, 14, 10, 40)), 3600);
        assert_eq!(local_clock(utc(2026, 12, 14, 10, 40), 3600), "11:40");
        assert_eq!(
            stamp(utc(2026, 12, 14, 10, 40) + 7, 3600),
            "2026-12-14 11:40:07"
        );
        assert_eq!(stamp(utc(2026, 1, 1, 0, 30), -3600), "2025-12-31 23:30:00");
        assert_eq!(berlin.offset_at(utc(2026, 3, 29, 0, 59)), 3600);
        assert_eq!(berlin.offset_at(utc(2026, 3, 29, 1, 0)), 7200);
        assert_eq!(berlin.offset_at(utc(2026, 10, 25, 0, 59)), 7200);
        assert_eq!(berlin.offset_at(utc(2026, 10, 25, 1, 0)), 3600);
        assert_eq!(
            zone("kyiv").unwrap().offset_at(utc(2026, 7, 1, 12, 0)),
            3 * 3600
        );
        assert_eq!(
            zone("moscow").unwrap().offset_at(utc(2026, 7, 1, 12, 0)),
            3 * 3600
        );
        assert_eq!(zone("london").unwrap().offset_at(utc(2026, 1, 1, 12, 0)), 0);
        assert!(zone("../etc").is_none() && zone("").is_none());
        assert_eq!(
            (utc_label(0), utc_label(3600), utc_label(-3 * 3600)),
            ("UTC".into(), "UTC+1".into(), "UTC−3".into())
        );
        assert_eq!(utc_label(19_800), "UTC+5:30");
        let ids: std::collections::HashSet<_> = ZONES.iter().map(|z| z.id).collect();
        assert_eq!(ids.len(), ZONES.len());
    }

    #[test]
    fn civil_dates_round_trip() {
        for days in [-1, 0, 59, 365, 10_957, 20_798, 47_482] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(days_from_civil(2026, 12, 11), 20_798);
        // 2026-12-11 is a Friday.
        assert_eq!(weekday(20_798), 4);
    }

    #[test]
    fn the_daily_limit_resets_at_pacific_midnight() {
        // Winter: midnight PST is 08:00 UTC.
        assert_eq!(
            next_pacific_midnight(utc(2026, 12, 11, 20, 0)),
            utc(2026, 12, 12, 8, 0)
        );
        assert_eq!(
            next_pacific_midnight(utc(2026, 12, 11, 7, 59)),
            utc(2026, 12, 11, 8, 0)
        );
        assert_eq!(
            next_pacific_midnight(utc(2026, 12, 11, 8, 0)),
            utc(2026, 12, 12, 8, 0)
        );
        // Summer: midnight PDT is 07:00 UTC.
        assert_eq!(
            next_pacific_midnight(utc(2026, 7, 1, 12, 0)),
            utc(2026, 7, 2, 7, 0)
        );
        // 2026: summer time from 8 March 10:00 UTC to 1 November 9:00 UTC.
        assert_eq!(nth_sunday(2026, 3, 2), days_from_civil(2026, 3, 8));
        assert_eq!(nth_sunday(2026, 11, 1), days_from_civil(2026, 11, 1));
        // The night into the switch to summer time is still winter at midnight.
        assert_eq!(
            next_pacific_midnight(utc(2026, 3, 8, 1, 0)),
            utc(2026, 3, 8, 8, 0)
        );
        assert_eq!(
            next_pacific_midnight(utc(2026, 3, 8, 12, 0)),
            utc(2026, 3, 9, 7, 0)
        );
        // And back: midnight of 1 November is still summer time, the next one winter.
        assert_eq!(
            next_pacific_midnight(utc(2026, 10, 31, 12, 0)),
            utc(2026, 11, 1, 7, 0)
        );
        assert_eq!(
            next_pacific_midnight(utc(2026, 11, 1, 12, 0)),
            utc(2026, 11, 2, 8, 0)
        );
    }

    #[test]
    fn offsets_and_spoken_dates() {
        assert_eq!(parse_offset("+0100"), Some(3600));
        assert_eq!(parse_offset("-0730"), Some(-27_000));
        assert_eq!(parse_offset("+0000"), Some(0));
        for bad in ["", "0100", "+01", "+01:00", "+9900", "+01a0"] {
            assert_eq!(parse_offset(bad), None, "{bad}");
        }
        let t = utc(2026, 12, 11, 19, 15);
        assert_eq!(spoken_date(t, 3600), "пятница, 11 декабря 2026, 20:15");
        assert_eq!(spoken_date(t, 5 * 3600), "суббота, 12 декабря 2026, 00:15");
        assert_eq!(local_clock(utc(2026, 12, 12, 8, 0), 3600), "09:00");
    }
}
