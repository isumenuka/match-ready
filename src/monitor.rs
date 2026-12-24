//! Light measuring while you play: one ping per second to the router and to the
//! internet, and every 15 seconds the CPU speed and temperature, free RAM and the busiest
//! programs.

use crate::apps::wide;
use crate::checks;
use crate::procs::{self, Proc};
use crate::report::Record;
use std::collections::HashMap;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetBestRoute, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho, ICMP_ECHO_REPLY, MIB_IPFORWARDROW,
};
use windows_sys::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhGetFormattedCounterValue, PdhOpenQueryW, PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W,
    PDH_FMT_DOUBLE,
};

/// Cloudflare's public address, 1.1.1.1. Riot's servers are never pinged.
pub const INTERNET: u32 = u32::from_ne_bytes([1, 1, 1, 1]);

const COUNTER_EVERY: Duration = Duration::from_secs(15);
const PING_EVERY: Duration = Duration::from_secs(1);
/// Windows looks for overdue pings only twice a second. With a limit below one
/// second it also gives up on answers that are still on their way.
const PING_LIMIT_MS: u32 = 1000;
/// A ping slower than this feels like lag in a game.
const SLOW_PING_MS: u32 = 100;
/// Some PCs report a fixed number that has nothing to do with the processor. While you
/// play, a real one is always warmer than this.
const REAL_CELSIUS: std::ops::Range<f64> = 40.0..130.0;

/// Lost, or so slow that you would notice it.
pub fn is_bad(ping: &Option<u32>) -> bool {
    ping.is_none_or(|ms| ms > SLOW_PING_MS)
}

// ---------------------------------------------------------------- ping

pub struct Pinger(HANDLE);

impl Drop for Pinger {
    fn drop(&mut self) {
        unsafe { IcmpCloseHandle(self.0) };
    }
}

impl Pinger {
    pub fn new() -> Option<Pinger> {
        let handle = unsafe { IcmpCreateFile() };
        (handle != INVALID_HANDLE_VALUE && !handle.is_null()).then_some(Pinger(handle))
    }

    /// Round trip in milliseconds, or `None` when no answer came in time.
    pub fn ping(&self, address: u32) -> Option<u32> {
        let data = [0u8; 32];
        let mut reply = [0u64; 32]; // room for the reply, the data and an error note
        unsafe {
            let answers = IcmpSendEcho(
                self.0,
                address,
                data.as_ptr().cast(),
                data.len() as u16,
                null(),
                reply.as_mut_ptr().cast(),
                std::mem::size_of_val(&reply) as u32,
                PING_LIMIT_MS,
            );
            let first = &*reply.as_ptr().cast::<ICMP_ECHO_REPLY>();
            (answers > 0 && first.Status == 0).then_some(first.RoundTripTime)
        }
    }
}

/// Address of the router that leads to the internet.
pub fn router() -> Option<u32> {
    unsafe {
        let mut row: MIB_IPFORWARDROW = std::mem::zeroed();
        let found = GetBestRoute(INTERNET, 0, &mut row) == 0;
        (found && row.dwForwardNextHop != 0).then_some(row.dwForwardNextHop)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Pings {
    sent: u32,
    bad: u32,
}

fn ping_until(stop: &AtomicBool, target: impl Fn() -> Option<u32>) -> Pings {
    let mut seen = Pings::default();
    let Some(pinger) = Pinger::new() else {
        return seen;
    };
    while !stop.load(Ordering::Relaxed) {
        let start = Instant::now();
        if let Some(address) = target() {
            seen.sent += 1;
            seen.bad += is_bad(&pinger.ping(address)) as u32;
        }
        rest(stop, PING_EVERY.saturating_sub(start.elapsed()));
    }
    seen
}

/// Sleeps, but wakes at once when `Monitor::finish` unparks the thread.
fn rest(stop: &AtomicBool, time: Duration) {
    let end = Instant::now() + time;
    while !stop.load(Ordering::Relaxed) {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        thread::park_timeout(left);
    }
}

// ---------------------------------------------------------------- CPU speed and temperature

struct Processor {
    query: isize,
    base_mhz: isize,
    percent: isize,
    /// Kelvin, for every place that the PC measures. Not every PC has this.
    kelvin: Option<isize>,
}

impl Drop for Processor {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.query) };
    }
}

impl Processor {
    fn new() -> Option<Processor> {
        unsafe {
            let mut query = 0;
            if PdhOpenQueryW(null(), 0, &mut query) != 0 {
                return None;
            }
            let mut processor = Processor {
                query,
                base_mhz: 0,
                percent: 0,
                kelvin: None,
            };
            let add = |name: &str, counter: &mut isize| {
                PdhAddEnglishCounterW(query, wide(name).as_ptr(), 0, counter) == 0
            };
            let ok = add(
                "\\Processor Information(0,0)\\Processor Frequency",
                &mut processor.base_mhz,
            ) && add(
                "\\Processor Information(_Total)\\% Processor Performance",
                &mut processor.percent,
            );
            let mut kelvin = 0;
            let found = add("\\Thermal Zone Information(*)\\Temperature", &mut kelvin);
            processor.kelvin = found.then_some(kelvin);
            PdhCollectQueryData(query);
            ok.then_some(processor)
        }
    }

    /// Average speed since the previous call.
    fn mhz(&self) -> Option<f64> {
        let value = |counter: isize| unsafe {
            let mut v: PDH_FMT_COUNTERVALUE = std::mem::zeroed();
            let status = PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, null_mut(), &mut v);
            (status == 0 && v.CStatus <= 1).then_some(v.Anonymous.doubleValue)
        };
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return None;
        }
        Some(value(self.base_mhz)? * value(self.percent)? / 100.0).filter(|mhz| *mhz > 0.0)
    }

    /// The hottest place, at the moment of the last call of `mhz`.
    fn celsius(&self) -> Option<f64> {
        let (mut bytes, mut count) = (0, 0);
        let mut list: Vec<PDH_FMT_COUNTERVALUE_ITEM_W> = Vec::new();
        // The first try only finds out how much room the list and its names need.
        for _ in 0..2 {
            list.reserve(bytes as usize / size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>() + 1);
            let (kelvin, room) = (self.kelvin?, list.as_mut_ptr());
            let status = unsafe {
                PdhGetFormattedCounterArrayW(kelvin, PDH_FMT_DOUBLE, &mut bytes, &mut count, room)
            };
            if status == 0 {
                unsafe { list.set_len(count as usize) };
                let good = list.iter().filter(|place| place.FmtValue.CStatus <= 1);
                return good
                    .map(|place| unsafe { place.FmtValue.Anonymous.doubleValue } - 273.15)
                    .filter(|celsius| REAL_CELSIUS.contains(celsius))
                    .reduce(f64::max);
            }
        }
        None
    }
}

// ---------------------------------------------------------------- busiest programs

#[derive(Default)]
struct Busy {
    used: HashMap<String, i64>,
    last: Vec<Proc>,
    since: Option<Instant>,
}

impl Busy {
    fn sample(&mut self, now: Vec<Proc>) {
        let before: HashMap<(u32, i64), i64> = self
            .last
            .iter()
            .map(|p| ((p.pid, p.started), p.cpu_100ns))
            .collect();
        for p in &now {
            // Id 0 is the idle time of the CPU, not a program.
            let Some(old) = before.get(&(p.pid, p.started)).filter(|_| p.pid != 0) else {
                continue;
            };
            *self.used.entry(p.name.clone()).or_default() += (p.cpu_100ns - old).max(0);
        }
        self.since.get_or_insert_with(Instant::now);
        self.last = now;
    }

    /// `chrome 12%  dwm 8%`, as in Task Manager, where 100% is the whole CPU.
    fn top(&self, ignore: &str, cpu_threads: usize) -> String {
        let secs = self.since.map_or(0.0, |t| t.elapsed().as_secs_f64());
        if secs < 1.0 {
            return String::new();
        }
        let ignore = ignore.to_lowercase();
        let mut all: Vec<(&String, f64)> = self
            .used
            .iter()
            .filter(|(name, _)| **name != ignore)
            .map(|(name, used)| (name, *used as f64 / 1e5 / secs / cpu_threads as f64))
            .filter(|(_, percent)| *percent >= 0.5)
            .collect();
        all.sort_by(|a, b| b.1.total_cmp(&a.1));
        let words: Vec<String> = all
            .iter()
            .take(3)
            .map(|(name, p)| format!("{} {p:.0}%", name.trim_end_matches(".exe")))
            .collect();
        words.join("  ")
    }
}

// ---------------------------------------------------------------- all together

pub struct Monitor {
    stop: Arc<AtomicBool>,
    pings: [JoinHandle<Pings>; 2],
    counters: JoinHandle<Record>,
}

impl Monitor {
    pub fn start(game: &str) -> Monitor {
        let stop = Arc::new(AtomicBool::new(false));
        let ping = |target: fn() -> Option<u32>| {
            let stop = stop.clone();
            thread::spawn(move || ping_until(&stop, target))
        };
        let pings = [ping(router), ping(|| Some(INTERNET))];
        let counters = {
            let (stop, game) = (stop.clone(), game.to_string());
            thread::spawn(move || watch_counters(&stop, &game))
        };
        Monitor {
            stop,
            pings,
            counters,
        }
    }

    /// Stops measuring and returns the figures of this session.
    pub fn finish(self) -> Record {
        self.stop.store(true, Ordering::Relaxed);
        let threads = self.pings.iter().map(|j| j.thread());
        threads.for_each(|t| t.unpark());
        self.counters.thread().unpark();
        let [router, internet] = self.pings.map(|j| j.join().unwrap_or_default());
        let mut rec = self.counters.join().unwrap_or_default();
        rec.router_sent = router.sent;
        rec.router_bad = router.bad;
        rec.internet_sent = internet.sent;
        rec.internet_bad = internet.bad;
        rec
    }
}

fn watch_counters(stop: &AtomicBool, game: &str) -> Record {
    let processor = Processor::new();
    let mut busy = Busy::default();
    let (mut mhz, mut celsius): (Vec<f64>, Vec<f64>) = Default::default();
    let mut free_low = u32::MAX;
    busy.sample(procs::snapshot().unwrap_or_default());
    loop {
        rest(stop, COUNTER_EVERY);
        mhz.extend(processor.as_ref().and_then(Processor::mhz));
        celsius.extend(processor.as_ref().and_then(Processor::celsius));
        free_low = free_low.min(checks::memory().0 as u32);
        if let Some(now) = procs::snapshot() {
            busy.sample(now);
        }
        // Asked last, so even the shortest session is measured once.
        if stop.load(Ordering::Relaxed) {
            break;
        }
    }
    let average = |all: &[f64]| (all.iter().sum::<f64>() / all.len().max(1) as f64) as u32;
    Record {
        cpu_mhz: average(&mhz),
        cpu_mhz_low: mhz.iter().copied().reduce(f64::min).unwrap_or(0.0) as u32,
        temp: average(&celsius),
        temp_high: celsius.iter().copied().fold(0.0, f64::max) as u32,
        free_mb_low: free_low,
        busiest: busy.top(game, thread::available_parallelism().map_or(1, |n| n.get())),
        ..Record::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(pid: u32, name: &str, cpu_secs: f64) -> Proc {
        Proc {
            pid,
            parent: 0,
            name: name.into(),
            session: 1,
            started: 7,
            cpu_100ns: (cpu_secs * 1e7) as i64,
            ram_bytes: 0,
        }
    }

    #[test]
    fn adds_up_cpu_use_and_leaves_out_the_game() {
        let mut busy = Busy::default();
        busy.sample(vec![
            program(0, "", 0.0),
            program(1, "chrome.exe", 5.0),
            program(2, "chrome.exe", 1.0),
            program(3, "game.exe", 0.0),
            program(4, "small.exe", 0.0),
        ]);
        busy.since = Some(Instant::now() - Duration::from_secs(10));
        busy.sample(vec![
            program(0, "", 90.0),
            program(1, "chrome.exe", 6.0),
            program(2, "chrome.exe", 1.5),
            program(3, "game.exe", 40.0),
            program(4, "small.exe", 0.01),
            program(5, "just-started.exe", 9.0),
        ]);
        assert_eq!(busy.top("Game.exe", 1), "chrome 15%");
        assert_eq!(busy.top("none", 4), "game 100%  chrome 4%");
    }

    #[test]
    fn reads_a_real_cpu_speed_and_temperature() {
        let processor = Processor::new().expect("counters");
        thread::sleep(Duration::from_millis(300));
        let mhz = processor.mhz().expect("a value");
        assert!((300.0..7000.0).contains(&mhz), "{mhz} MHz");
        // GitHub's machines have no temperature.
        let celsius = processor.celsius();
        println!("{mhz:.0} MHz, {celsius:?} °C");
        assert!(celsius.is_none_or(|c| REAL_CELSIUS.contains(&c)));
    }

    #[test]
    fn a_ping_to_this_pc_is_answered_and_a_dead_address_is_not() {
        let p = Pinger::new().unwrap();
        let near = p.ping(u32::from_ne_bytes([127, 0, 0, 1]));
        assert!(near.is_some() && !is_bad(&near));
        // 192.0.2.0/24 is reserved for examples and never answers.
        let nowhere = p.ping(u32::from_ne_bytes([192, 0, 2, 1]));
        assert!(nowhere.is_none() && is_bad(&nowhere) && is_bad(&Some(101)));
    }

    /// Stop can come before the first look at the counters.
    #[test]
    fn even_the_shortest_session_has_figures() {
        let seen = Monitor::start("none.exe").finish();
        assert!(seen.free_mb_low > 0);
    }

    #[test]
    fn stops_at_once_when_asked() {
        let monitor = Monitor::start("none.exe");
        thread::sleep(Duration::from_millis(300));
        let start = Instant::now();
        let seen = monitor.finish();
        assert!(start.elapsed() < Duration::from_secs(3), "far less than 15");
        assert!(seen.internet_sent >= 1);
        assert!(seen.free_mb_low > 0);
    }
}
