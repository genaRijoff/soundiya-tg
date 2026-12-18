//! The speaker's own numbers for the panel's tiles: memory, processor, Wi‑Fi, temperature,
//! free space on `/data`, time since start. Read from `/proc` and `/sys` when the page asks,
//! and every `SAMPLE_EVERY` for the graphs (kept in memory only, a day of them); whatever
//! cannot be read (another kernel, no Wi‑Fi statistics, no sensor) is left out, not guessed.
use serde::Serialize;
use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};

const MB: u64 = 1024 * 1024;
/// Where the speaker keeps its data, and updates need room.
const DATA: &str = "/data";
/// A processor sample older than this says nothing about now: two fresh ones are taken.
const SAMPLE_FRESH: Duration = Duration::from_secs(60);
const SAMPLE_GAP: Duration = Duration::from_millis(300);
/// The graphs take a point this often, and keep a day of them.
pub const SAMPLE_EVERY: Duration = Duration::from_secs(30);
const HISTORY: usize = 2880;
/// soundiya's process name, for its share of the processor.
const SOUNDIYA: &str = "soundiya";

#[derive(Serialize, Debug, Default, PartialEq)]
pub struct Stats {
    /// Memory in use (not available to programs) and in all, MB.
    pub mem_used: Option<u64>,
    pub mem_total: Option<u64>,
    /// Processor load since the last look, %.
    pub cpu: Option<u8>,
    /// The part of it soundiya and this bot took, %.
    pub own: Option<u8>,
    /// The processor's temperature, °C.
    pub temp: Option<f32>,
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

/// `points` as at most `max`, each the average of a run of them; a number missing from a whole
/// run stays missing.
fn thin(points: &[Point], max: usize) -> Vec<Point> {
    if points.len() <= max || max == 0 {
        return points.to_vec();
    }
    let run = points.len().div_ceil(max);
    points
        .chunks(run)
        .map(|run| {
            let average = |f: fn(&Point) -> Option<f32>| {
                let values: Vec<f32> = run.iter().filter_map(f).collect();
                (!values.is_empty()).then(|| values.iter().sum::<f32>() / values.len() as f32)
            };
            let percent = |f: fn(&Point) -> Option<f32>| average(f).map(|v| v.round() as u8);
            Point {
                at: run[run.len() - 1].at,
                cpu: percent(|p| p.cpu.map(f32::from)),
                own: percent(|p| p.own.map(f32::from)),
                mem: percent(|p| p.mem.map(f32::from)),
                wifi: average(|p| p.wifi.map(|w| w as f32)).map(|v| v.round() as i32),
                temp: average(|p| p.temp).map(|t| (t * 10.0).round() / 10.0),
            }
        })
        .collect()
}

/// Processor time from `/proc/stat`: all of it, and the idle part (waiting for disks included).
#[derive(Clone, Copy, Debug, PartialEq)]
struct CpuTimes {
    total: u64,
    idle: u64,
}

/// One point of the graphs.
#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
pub struct Point {
    /// Unix time, seconds.
    pub at: u64,
    pub cpu: Option<u8>,
    /// soundiya's and this bot's part of the processor, %.
    pub own: Option<u8>,
    /// Memory in use, % of all.
    pub mem: Option<u8>,
    pub wifi: Option<i32>,
    pub temp: Option<f32>,
}

/// A processor sample: the machine's ticks, and those of soundiya and this bot.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CpuSample {
    times: CpuTimes,
    own: Option<u64>,
}

/// Keeps the last processor sample (the load is the change since then) and the graphs' points.
#[derive(Default)]
pub struct Sampler {
    last: Mutex<Option<(Instant, CpuSample)>>,
    history: Mutex<VecDeque<Point>>,
    /// soundiya's process id, as last found.
    soundiya: Mutex<Option<u32>>,
}

impl Sampler {
    pub async fn read(&self) -> Stats {
        let (mem_used, mem_total) = read("/proc/meminfo")
            .and_then(|t| memory(&t))
            .unzip();
        let (data_free, data_total) = space(DATA).unzip();
        let (cpu, own) = self.cpu().await;
        Stats {
            mem_used,
            mem_total,
            cpu,
            own,
            temp: temperature(),
            wifi: read("/proc/net/wireless").and_then(|t| wifi_level(&t)),
            data_free,
            data_total,
            uptime: read("/proc/uptime").and_then(|t| uptime(&t)),
            bot: crate::VERSION,
        }
    }

    /// Takes a point for the graphs.
    pub async fn sample(&self) {
        let stats = self.read().await;
        self.note(&stats);
    }

    /// Keeps `stats` as a point for the graphs, unless one was taken within `SAMPLE_EVERY`.
    pub fn note(&self, stats: &Stats) {
        let now = crate::ask::clock::now();
        let recent = self
            .history
            .lock()
            .unwrap()
            .back()
            .is_some_and(|last| now < last.at + SAMPLE_EVERY.as_secs());
        if recent {
            return;
        }
        let mem = stats
            .mem_used
            .zip(stats.mem_total)
            .filter(|&(_, total)| total > 0)
            .map(|(used, total)| (used * 100 / total).min(100) as u8);
        let point = Point {
            at: now,
            cpu: stats.cpu,
            own: stats.own,
            mem,
            wifi: stats.wifi,
            temp: stats.temp,
        };
        let mut history = self.history.lock().unwrap();
        if history.len() == HISTORY {
            history.pop_front();
        }
        history.push_back(point);
    }

    /// The last `n` points, oldest first.
    pub fn recent(&self, n: usize) -> Vec<Point> {
        let history = self.history.lock().unwrap();
        history
            .iter()
            .skip(history.len().saturating_sub(n))
            .copied()
            .collect()
    }

    /// The points of the last `seconds`, at most `max` of them: when there are more, each
    /// shown point is the average of a run of them (the latest run's time).
    pub fn range(&self, seconds: u64, max: usize) -> Vec<Point> {
        let now = crate::ask::clock::now();
        let history = self.history.lock().unwrap();
        let points: Vec<Point> = history
            .iter()
            .filter(|p| p.at + seconds >= now)
            .copied()
            .collect();
        thin(&points, max)
    }

    fn sample_now(&self) -> Option<CpuSample> {
        let times = read("/proc/stat").and_then(|t| cpu_times(&t))?;
        Some(CpuSample {
            times,
            own: self.own_ticks(),
        })
    }

    /// The processor load since the last sample, and soundiya's and this bot's part of it.
    async fn cpu(&self) -> (Option<u8>, Option<u8>) {
        let fresh = self
            .last
            .lock()
            .unwrap()
            .filter(|(at, _)| at.elapsed() < SAMPLE_FRESH);
        let before = match fresh {
            Some((_, sample)) => sample,
            None => {
                let Some(first) = self.sample_now() else {
                    return (None, None);
                };
                tokio::time::sleep(SAMPLE_GAP).await;
                first
            }
        };
        let Some(now) = self.sample_now() else {
            return (None, None);
        };
        *self.last.lock().unwrap() = Some((Instant::now(), now));
        let own = before.own.zip(now.own).and_then(|(b, n)| {
            share(
                n.checked_sub(b)?,
                now.times.total.checked_sub(before.times.total)?,
            )
        });
        (cpu_load(before.times, now.times), own)
    }

    /// Ticks spent by soundiya and this bot; `None` when this bot's cannot be read.
    fn own_ticks(&self) -> Option<u64> {
        let bot = read("/proc/self/stat").and_then(|t| process_ticks(&t))?;
        let mut pid = self.soundiya.lock().unwrap();
        let ticks = |p: u32| {
            let named = read(&format!("/proc/{p}/comm")).is_some_and(|c| c.trim() == SOUNDIYA);
            named
                .then(|| read(&format!("/proc/{p}/stat")).and_then(|t| process_ticks(&t)))
                .flatten()
        };
        let soundiya = match pid.and_then(ticks) {
            Some(t) => Some(t),
            None => {
                *pid = find_process(SOUNDIYA);
                pid.and_then(ticks)
            }
        };
        Some(bot + soundiya.unwrap_or(0))
    }
}

/// `part` ticks of `total`, %.
fn share(part: u64, total: u64) -> Option<u8> {
    (total > 0).then(|| (part * 100 / total).min(100) as u8)
}

/// The process with this name (`/proc/<pid>/comm`), if one runs.
fn find_process(name: &str) -> Option<u32> {
    std::fs::read_dir("/proc")
        .ok()?
        .flatten()
        .find_map(|entry| {
            let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
            let comm = read(&format!("/proc/{pid}/comm"))?;
            (comm.trim() == name).then_some(pid)
        })
}

/// `/proc/<pid>/stat`: user and system ticks (fields 14 and 15; the name in brackets may hold
/// spaces, so they are counted after its closing bracket).
fn process_ticks(text: &str) -> Option<u64> {
    let rest = &text[text.rfind(')')? + 1..];
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let user: u64 = fields.get(11)?.parse().ok()?;
    let system: u64 = fields.get(12)?.parse().ok()?;
    Some(user + system)
}

/// The first thermal zone that reads, °C.
fn temperature() -> Option<f32> {
    (0..4).find_map(|zone| {
        read(&format!("/sys/class/thermal/thermal_zone{zone}/temp")).and_then(|t| celsius(&t))
    })
}

/// "52000" (millidegrees, as most kernels give it) or "52" → 52.0; nonsense → none.
fn celsius(text: &str) -> Option<f32> {
    let value: f32 = text.trim().parse().ok()?;
    let degrees = if value.abs() >= 1000.0 {
        value / 1000.0
    } else {
        value
    };
    (-40.0..=150.0)
        .contains(&degrees)
        .then(|| (degrees * 10.0).round() / 10.0)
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
    fn temperatures_and_process_ticks() {
        assert_eq!(celsius("52000\n"), Some(52.0));
        assert_eq!(celsius("48250"), Some(48.3));
        assert_eq!(celsius("61"), Some(61.0));
        assert_eq!(celsius("-273000"), None);
        assert_eq!(celsius("hot"), None);
        let stat =
            "1234 (sound iya) S 1 1234 1234 0 -1 4194560 500 0 0 0 150 50 0 0 20 0 9 0 100 1 2";
        assert_eq!(process_ticks(stat), Some(200));
        assert_eq!(process_ticks("1 (x) S 1"), None);
        assert_eq!(share(5, 200), Some(2));
        assert_eq!(share(5, 0), None);
        // This test's own process can be read.
        assert!(
            read("/proc/self/stat")
                .and_then(|t| process_ticks(&t))
                .is_some()
        );
    }

    #[tokio::test]
    async fn the_graphs_keep_a_point_per_period() {
        let sampler = Sampler::default();
        sampler.sample().await;
        // Another look within the period adds nothing.
        sampler.sample().await;
        assert_eq!(sampler.recent(40).len(), 1);
        // One taken a period ago: the next look adds a point.
        sampler.history.lock().unwrap()[0].at -= SAMPLE_EVERY.as_secs();
        let stats = sampler.read().await;
        sampler.note(&stats);
        let points = sampler.recent(40);
        assert_eq!(points.len(), 2);
        assert!(points[0].at < points[1].at);
        assert_eq!(sampler.recent(1), points[1..]);
        // A day of them at most.
        for _ in 0..HISTORY {
            if let Some(last) = sampler.history.lock().unwrap().back_mut() {
                last.at -= SAMPLE_EVERY.as_secs();
            }
            sampler.note(&stats);
        }
        assert_eq!(sampler.recent(usize::MAX).len(), HISTORY);
    }

    #[test]
    fn long_ranges_are_averaged() {
        let point = |at, cpu| Point {
            at,
            cpu: Some(cpu),
            own: None,
            mem: Some(50),
            wifi: Some(-60 - 2 * (at % 2) as i32),
            temp: Some(40.0 + at as f32 / 10.0),
        };
        let points: Vec<Point> = (0..10).map(|i| point(i, (i * 10) as u8)).collect();
        assert_eq!(thin(&points, 10), points);
        assert_eq!(thin(&points, 0), points);
        let five = thin(&points, 5);
        assert_eq!(five.len(), 5);
        assert_eq!(five[0].at, 1);
        assert_eq!(five[0].cpu, Some(5));
        assert_eq!(five[4].cpu, Some(85));
        assert_eq!(five[0].own, None);
        assert_eq!(five[0].wifi, Some(-61));
        assert_eq!(five[0].temp, Some(40.1));
        // 10 into at most 4: runs of 3, the last one shorter.
        let four = thin(&points, 4);
        assert_eq!(four.iter().map(|p| p.at).collect::<Vec<_>>(), [2, 5, 8, 9]);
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
