//! The speaker's own numbers for the panel's tiles: memory, processor, Wi‑Fi, free space on
//! `/data`, time since start. Read from `/proc` when the page asks; whatever cannot be read
//! (another kernel, no Wi‑Fi statistics) is left out rather than guessed.
use serde::Serialize;
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

const MB: u64 = 1024 * 1024;
/// Where the speaker keeps its data, and updates need room.
const DATA: &str = "/data";
/// A processor sample older than this says nothing about now: two fresh ones are taken.
const SAMPLE_FRESH: Duration = Duration::from_secs(60);
const SAMPLE_GAP: Duration = Duration::from_millis(300);

#[derive(Serialize, Debug, Default, PartialEq)]
pub struct Stats {
    /// Memory in use (not available to programs) and in all, MB.
    pub mem_used: Option<u64>,
    pub mem_total: Option<u64>,
    /// Processor load since the last look, %.
    pub cpu: Option<u8>,
    /// Wi‑Fi signal, dBm.
    pub wifi: Option<i32>,
    /// Free and total space on `/data`, MB.
    pub data_free: Option<u64>,
    pub data_total: Option<u64>,
    /// Seconds since the speaker started.
    pub uptime: Option<u64>,
    /// This bot's version.
    pub bot: &'static str,
}

/// Processor time from `/proc/stat`: all of it, and the idle part (waiting for disks included).
#[derive(Clone, Copy, Debug, PartialEq)]
struct CpuTimes {
    total: u64,
    idle: u64,
}

/// Keeps the last processor sample: the load is the change since then.
#[derive(Default)]
pub struct Sampler {
    last: Mutex<Option<(Instant, CpuTimes)>>,
}

impl Sampler {
    pub async fn read(&self) -> Stats {
        let (mem_used, mem_total) = read("/proc/meminfo")
            .and_then(|t| memory(&t))
            .unzip();
        let (data_free, data_total) = space(DATA).unzip();
        Stats {
            mem_used,
            mem_total,
            cpu: self.cpu().await,
            wifi: read("/proc/net/wireless").and_then(|t| wifi_level(&t)),
            data_free,
            data_total,
            uptime: read("/proc/uptime").and_then(|t| uptime(&t)),
            bot: env!("CARGO_PKG_VERSION"),
        }
    }

    async fn cpu(&self) -> Option<u8> {
        let sample = || read("/proc/stat").and_then(|t| cpu_times(&t));
        let fresh = self
            .last
            .lock()
            .unwrap()
            .filter(|(at, _)| at.elapsed() < SAMPLE_FRESH);
        let before = match fresh {
            Some((_, times)) => times,
            None => {
                let first = sample()?;
                tokio::time::sleep(SAMPLE_GAP).await;
                first
            }
        };
        let now = sample()?;
        *self.last.lock().unwrap() = Some((Instant::now(), now));
        cpu_load(before, now)
    }
}

fn read(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// `/proc/meminfo` → (in use, in all), MB.
fn memory(text: &str) -> Option<(u64, u64)> {
    let field = |name: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(':'))
            .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
    };
    let total = field("MemTotal")?;
    let available = field("MemAvailable")?;
    Some((total.saturating_sub(available) / 1024, total / 1024))
}

/// The first line of `/proc/stat`: user nice system idle iowait irq softirq steal (guest time
/// is counted in user already).
fn cpu_times(text: &str) -> Option<CpuTimes> {
    let line = text.lines().next()?.strip_prefix("cpu ")?;
    let values: Vec<u64> = line
        .split_whitespace()
        .take(8)
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    if values.len() < 5 {
        return None;
    }
    Some(CpuTimes {
        total: values.iter().sum(),
        idle: values[3] + values[4],
    })
}

fn cpu_load(before: CpuTimes, now: CpuTimes) -> Option<u8> {
    let total = now.total.checked_sub(before.total)?;
    let idle = now.idle.checked_sub(before.idle)?;
    if total == 0 {
        return None;
    }
    let busy = total.saturating_sub(idle) * 100 / total;
    u8::try_from(busy.min(100)).ok()
}

/// `/proc/net/wireless`: the signal level of the first interface, dBm. Some drivers give it as
/// an unsigned byte (210 for −46).
fn wifi_level(text: &str) -> Option<i32> {
    let line = text.lines().skip(2).find(|l| l.contains(':'))?;
    let fields: Vec<&str> = line.split(':').nth(1)?.split_whitespace().collect();
    let level = fields.get(2)?.trim_end_matches('.').parse::<f64>().ok()?;
    let dbm = if level > 63.0 { level - 256.0 } else { level };
    // Not a signal: 0, or out of what radios report.
    (dbm < 0.0 && dbm > -120.0).then_some(dbm.round() as i32)
}

/// `/proc/uptime`: whole seconds.
fn uptime(text: &str) -> Option<u64> {
    let seconds = text.split_whitespace().next()?.parse::<f64>().ok()?;
    (seconds >= 0.0).then_some(seconds as u64)
}

/// Free (for programs) and total space of the file system at `path`, MB.
// The statvfs fields are 32-bit on the speaker (armv7) and 64-bit on a PC: `u64::from` fits both.
#[allow(clippy::useless_conversion)]
fn space(path: &str) -> Option<(u64, u64)> {
    let path = std::ffi::CString::new(path).ok()?;
    // SAFETY: an all-zero statvfs is a valid value of this plain C struct.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` is a NUL-terminated string and `stat` a writable statvfs, as the call wants.
    if unsafe { libc::statvfs(path.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    let block = u64::from(stat.f_frsize);
    Some((
        u64::from(stat.f_bavail) * block / MB,
        u64::from(stat.f_blocks) * block / MB,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_in_use_is_what_programs_cannot_have() {
        let text = "MemTotal:         241664 kB\nMemFree:           20480 kB\nMemAvailable:      52224 kB\n";
        assert_eq!(memory(text), Some((185, 236)));
        assert_eq!(memory("MemTotal: 1000 kB\n"), None);
        assert_eq!(memory(""), None);
    }

    #[test]
    fn the_processor_load_is_the_change_between_two_samples() {
        let before = cpu_times("cpu  100 0 50 800 50 0 0 0 0 0\ncpu0 1 2 3 4\n").unwrap();
        assert_eq!(before, CpuTimes { total: 1000, idle: 850 });
        let now = cpu_times("cpu  150 0 100 880 70 0 0 0 0 0\n").unwrap();
        // 200 more ticks, 100 of them idle.
        assert_eq!(cpu_load(before, now), Some(50));
        assert_eq!(cpu_load(now, now), None);
        // Counters that went back (another boot): no number.
        assert_eq!(cpu_load(now, before), None);
        assert_eq!(cpu_times("cpu0 1 2 3 4 5\n"), None);
        assert_eq!(cpu_times("cpu  1 x 3 4 5\n"), None);
    }

    #[test]
    fn the_wifi_level_reads_both_ways_drivers_give_it() {
        let head = "Inter-| sta-|   Quality        |   Discarded packets               | Missed | WE\n \
                    face | tus | link level noise |  nwid  crypt   frag  retry   misc | beacon | 22\n";
        assert_eq!(wifi_level(&format!("{head} wlan0: 0000   64.  -46.  -256        0      0      0      0      0        0\n")), Some(-46));
        assert_eq!(wifi_level(&format!("{head} wlan0: 0000   64.  210.  0        0      0      0      0      0        0\n")), Some(-46));
        assert_eq!(wifi_level(&format!("{head} wlan0: 0000   0.  0.  0  0 0 0 0 0 0\n")), None);
        assert_eq!(wifi_level(head), None);
        assert_eq!(wifi_level(""), None);
    }

    #[test]
    fn uptime_and_space() {
        assert_eq!(uptime("100423.57 381025.13\n"), Some(100_423));
        assert_eq!(uptime("x"), None);
        let (free, total) = space("/").unwrap();
        assert!(total > 0 && free <= total);
        assert_eq!(space("/no/such/place"), None);
        assert_eq!(space("bad\0path"), None);
    }
}
