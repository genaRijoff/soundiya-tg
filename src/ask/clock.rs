//! Dates without a time-zone library: Gemini's daily limits reset at midnight Pacific time,
//! and the model is told the speaker's local date and time with each question.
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

/// The speaker's UTC offset in seconds, from `date +%z` (busybox has it), asked at most once
/// an hour; UTC when it cannot be read.
pub fn local_offset() -> i64 {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(year: i64, month: i64, day: i64, hour: i64, minute: i64) -> u64 {
        (days_from_civil(year, month, day) * DAY + hour * 3600 + minute * 60) as u64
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
