//! Reads VALORANT's own log after the game has closed and turns it into a few numbers.
//! Only performance figures are kept. Names, ids and addresses are never stored.

use crate::{config, launch::GAME_EXE, procs};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use windows_sys::Win32::System::SystemInformation::GetSystemTime;

/// Rounds shorter than this are warm-ups and glitches.
const MIN_ROUND_SECS: f64 = 20.0;
/// Shorter connections are loading screens and the practice range.
const MIN_MATCH_SECS: f64 = 240.0;
/// A measurement belongs to the log that starts at most this much earlier or later.
const SAME_GAME_SECS: i64 = 300;

/// About three games. One good game can be luck.
const ENOUGH_ROUNDS: u32 = 60;

pub const FRESH_HOURS: f64 = 8.0;
pub const STALE_HOURS: f64 = 20.0;

/// One game session: from starting VALORANT to closing it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Record {
    /// Start time from the log (UTC). Also the key that prevents duplicates.
    pub start: String,
    /// Started with this app, so it also has what the monitor measured.
    pub boosted: bool,
    pub wifi_reconnected: bool,
    pub uptime_h: f64,
    pub rounds: u32,
    pub round_secs: f64,
    pub frames: u64,
    /// Frames slower than 60 FPS.
    pub slow_frames: u64,
    pub match_secs: f64,
    pub packets: u64,
    pub lost: u64,
    pub bursts: u32,
    pub router_sent: u32,
    /// Pings that were lost or took longer than 100 ms.
    pub router_bad: u32,
    pub internet_sent: u32,
    pub internet_bad: u32,
    pub cpu_mhz: u32,
    pub cpu_mhz_low: u32,
    pub free_mb_low: u32,
    pub busiest: String,
    /// Time the graphics card needs for one frame, in milliseconds. 0 means not known.
    pub gpu_ms: f64,
    /// The same for the processor.
    pub work_ms: f64,
    /// The laptop's performance mode was on. See cooling.rs.
    pub performance: bool,
    /// Stop was pressed before the game was closed. Such a session is not compared.
    pub stopped: bool,
    /// Average and highest temperature of the processor in °C. 0 means not known.
    pub temp: u32,
    pub temp_high: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Match {
    pub uptime_h: f64,
    pub secs: f64,
    pub packets: u64,
    pub lost: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Log {
    pub record: Record,
    pub matches: Vec<Match>,
}

pub fn percent(lost: u64, received: u64) -> f64 {
    let all = lost + received;
    if all == 0 {
        0.0
    } else {
        100.0 * lost as f64 / all as f64
    }
}

impl Record {
    pub fn fps(&self) -> f64 {
        if self.round_secs > 0.0 {
            self.frames as f64 / self.round_secs
        } else {
            0.0
        }
    }

    pub fn slow_per_min(&self) -> f64 {
        if self.round_secs > 0.0 {
            self.slow_frames as f64 / (self.round_secs / 60.0)
        } else {
            0.0
        }
    }

    pub fn loss(&self) -> f64 {
        percent(self.lost, self.packets)
    }

    /// Takes over what the monitor measured while this session was played.
    fn add_measured(&mut self, m: &Record) {
        self.boosted = m.boosted;
        self.wifi_reconnected = m.wifi_reconnected;
        self.router_sent = m.router_sent;
        self.router_bad = m.router_bad;
        self.internet_sent = m.internet_sent;
        self.internet_bad = m.internet_bad;
        self.cpu_mhz = m.cpu_mhz;
        self.cpu_mhz_low = m.cpu_mhz_low;
        self.free_mb_low = m.free_mb_low;
        self.busiest = m.busiest.clone();
        self.performance = m.performance;
        self.stopped = m.stopped;
        self.temp = m.temp;
        self.temp_high = m.temp_high;
    }
}

// ---------------------------------------------------------------- reading a log

#[derive(Default)]
struct Round {
    open: bool,
    frametime: f64,
    frames: u64,
    slow: u64,
    secs: f64,
    gpu_ms: f64,
    work_ms: f64,
}

pub fn parse<R: BufRead>(mut input: R) -> Option<Log> {
    let mut log = Log::default();
    let mut round = Round::default();
    let mut current = Match {
        uptime_h: 0.0,
        secs: 0.0,
        packets: 0,
        lost: 0,
    };
    let mut line = Vec::with_capacity(512);
    loop {
        line.clear();
        if input.read_until(b'\n', &mut line).ok()? == 0 {
            break;
        }
        match line.first() {
            Some(b'[') => event(&line, &mut log.record, &mut round, &mut current),
            Some(b' ' | b'\t') => figure(&line, &mut log, &mut round, &mut current),
            _ => {}
        }
    }
    // Until here these were the times for all frames together.
    log.record.gpu_ms /= log.record.frames.max(1) as f64;
    log.record.work_ms /= log.record.frames.max(1) as f64;
    (!log.record.start.is_empty()).then_some(log)
}

/// `[2026.12.23-17.05.30:052][ 12]LogSomething: text`
fn event(line: &[u8], rec: &mut Record, round: &mut Round, current: &mut Match) {
    if rec.start.is_empty() && line.len() > 20 && line[5] == b'.' && line[11] == b'-' {
        rec.start = String::from_utf8_lossy(&line[1..20]).into_owned();
    }
    let Some(at) = line
        .iter()
        .enumerate()
        .filter(|(_, c)| **c == b']')
        .nth(1)
        .map(|(i, _)| i + 1)
    else {
        return;
    };
    let text = &line[at..];
    if text.starts_with(b"LogGameFlowStateManager: [PlatformTime: ") {
        // The game's clock counts from the last real restart of Windows.
        let uptime_h = number(&String::from_utf8_lossy(&text[40..])) / 3600.0;
        if rec.uptime_h == 0.0 {
            rec.uptime_h = uptime_h;
        }
        current.uptime_h = uptime_h;
    } else if text.starts_with(b"LogAresNetDriver: Warning: [Client] Burst Loss Detected!") {
        rec.bursts += 1;
    } else if text.starts_with(b"LogClientPerRoundTelemetryComponent: End of Round") {
        *round = Round {
            open: true,
            ..Round::default()
        };
    }
}

/// `    Total Frames: 12110` or `  ->  InTotalPacketsLost: 32 (0.05%)`
fn figure(line: &[u8], log: &mut Log, round: &mut Round, current: &mut Match) {
    let line = String::from_utf8_lossy(line);
    let line = line.trim().trim_start_matches("->").trim_start();
    let Some((key, value)) = line.split_once(':') else {
        return;
    };
    let rec = &mut log.record;
    match key {
        "Avg.Frametime (ms)" => round.frametime = number(value),
        "Total Frames" => round.frames = number(value) as u64,
        "Game Thread Frames Under 1 fps"
        | "Game Thread Frames Over 1 fps"
        | "Game Thread Frames Over 10 fps"
        | "Game Thread Frames Over 15 fps"
        | "Game Thread Frames Over 30 fps" => round.slow += number(value) as u64,
        "Total Time(secs)" => round.secs = number(value),
        "GPU Time(mean)" => round.gpu_ms = number(value),
        "Avg. Work (ms)" => round.work_ms = number(value),
        "RHI" => {
            if round.open && round.frametime > 0.0 && round.secs > MIN_ROUND_SECS {
                rec.rounds += 1;
                rec.round_secs += round.secs;
                rec.frames += round.frames;
                rec.slow_frames += round.slow;
                rec.gpu_ms += round.gpu_ms * round.frames as f64;
                rec.work_ms += round.work_ms * round.frames as f64;
            }
            round.open = false;
        }
        "TotalLifetime" => current.secs = number(value),
        "InTotalPackets" => current.packets = number(value) as u64,
        "InTotalPacketsLost" => {
            current.lost = number(value) as u64;
            if current.secs > MIN_MATCH_SECS {
                rec.match_secs += current.secs;
                rec.packets += current.packets;
                rec.lost += current.lost;
                log.matches.push(*current);
            }
        }
        _ => {}
    }
}

fn number(text: &str) -> f64 {
    let text = text.trim_start();
    let end = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
        .unwrap_or(text.len());
    text[..end].parse().unwrap_or(0.0)
}

/// The time now (UTC), written the way VALORANT writes it in its logs.
pub fn utc_now() -> String {
    let mut t = unsafe { std::mem::zeroed() };
    unsafe { GetSystemTime(&mut t) };
    format!(
        "{:04}.{:02}.{:02}-{:02}.{:02}.{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

/// Seconds since the year 0, for comparing two times like `2026.12.23-17.05.30`.
fn seconds(time: &str) -> Option<i64> {
    let parts: Option<Vec<i64>> = time.split(['.', '-']).map(|p| p.parse().ok()).collect();
    let [year, month, day, hour, minute, second] = parts?[..] else {
        return None;
    };
    // Counting years from March puts the leap day at the end.
    let (y, m) = if month > 2 {
        (year, month - 3)
    } else {
        (year - 1, month + 9)
    };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + day;
    Some(((days * 24 + hour) * 60 + minute) * 60 + second)
}

fn log_folder() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").unwrap_or_default();
    Path::new(&base).join("VALORANT\\Saved\\Logs")
}

/// All logs VALORANT has kept, oldest first. Refuses while the game may be running, or
/// the program that plays its part in a test.
fn read_logs(game: &str) -> Result<Vec<Log>, String> {
    if [GAME_EXE, game].map(procs::is_running) != [Some(false); 2] {
        return Err("The report comes when the game is closed.".into());
    }
    let mut files: Vec<PathBuf> = fs::read_dir(log_folder())
        .map_err(|_| "VALORANT has not written any logs yet.".to_string())?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            name.starts_with("ShooterGame") && name.ends_with(".log")
        })
        .collect();
    files.sort();
    // The logs are independent, so read them side by side.
    let mut logs: Vec<Log> = std::thread::scope(|s| {
        let jobs: Vec<_> = files
            .iter()
            .map(|p| s.spawn(move || File::open(p).ok().and_then(|f| parse(BufReader::new(f)))))
            .collect();
        jobs.into_iter()
            .filter_map(|j| j.join().ok().flatten())
            .collect()
    });
    logs.sort_by(|a, b| a.record.start.cmp(&b.record.start));
    Ok(logs)
}

// ---------------------------------------------------------------- history file

const HEADER: &str = "start_utc,boosted,wifi_reconnected,uptime_h,rounds,round_secs,frames,\
slow_frames,match_secs,packets,lost,bursts,router_sent,router_bad,internet_sent,internet_bad,\
cpu_mhz,cpu_mhz_low,free_mb_low,busiest,gpu_ms,work_ms,performance,stopped,temp,temp_high";
/// The columns after these came later, so older lines do not have them.
const OLD_COLUMNS: usize = 20;

impl Record {
    fn to_line(&self) -> String {
        format!(
            "{},{},{},{:.2},{},{:.1},{},{},{:.1},{},{},{},{},{},{},{},{},{},{},{},{:.3},{:.3},{},{},{},{}",
            self.start,
            self.boosted as u8,
            self.wifi_reconnected as u8,
            self.uptime_h,
            self.rounds,
            self.round_secs,
            self.frames,
            self.slow_frames,
            self.match_secs,
            self.packets,
            self.lost,
            self.bursts,
            self.router_sent,
            self.router_bad,
            self.internet_sent,
            self.internet_bad,
            self.cpu_mhz,
            self.cpu_mhz_low,
            self.free_mb_low,
            self.busiest.replace([',', '\n', '\r'], " "),
            self.gpu_ms,
            self.work_ms,
            self.performance as u8,
            self.stopped as u8,
            self.temp,
            self.temp_high
        )
    }

    fn from_line(line: &str) -> Option<Record> {
        fn get<T: std::str::FromStr>(f: &[&str], i: usize) -> Option<T> {
            f.get(i)?.parse().ok()
        }
        let f: Vec<&str> = line.split(',').collect();
        if !(OLD_COLUMNS..=HEADER.split(',').count()).contains(&f.len()) {
            return None;
        }
        Some(Record {
            start: f[0].to_string(),
            boosted: f[1] == "1",
            wifi_reconnected: f[2] == "1",
            uptime_h: get(&f, 3)?,
            rounds: get(&f, 4)?,
            round_secs: get(&f, 5)?,
            frames: get(&f, 6)?,
            slow_frames: get(&f, 7)?,
            match_secs: get(&f, 8)?,
            packets: get(&f, 9)?,
            lost: get(&f, 10)?,
            bursts: get(&f, 11)?,
            router_sent: get(&f, 12)?,
            router_bad: get(&f, 13)?,
            internet_sent: get(&f, 14)?,
            internet_bad: get(&f, 15)?,
            cpu_mhz: get(&f, 16)?,
            cpu_mhz_low: get(&f, 17)?,
            free_mb_low: get(&f, 18)?,
            busiest: f[19].to_string(),
            gpu_ms: get(&f, 20).unwrap_or(0.0),
            work_ms: get(&f, 21).unwrap_or(0.0),
            performance: f.get(22) == Some(&"1"),
            stopped: f.get(23) == Some(&"1"),
            temp: get(&f, 24).unwrap_or(0),
            temp_high: get(&f, 25).unwrap_or(0),
        })
    }
}

fn history_file() -> PathBuf {
    config::folder().join("history.csv")
}

/// Measurements that wait for VALORANT to close, because only then its log may be read.
fn waiting_file() -> PathBuf {
    config::folder().join("waiting.csv")
}

fn load(file: &Path) -> Vec<Record> {
    let text = fs::read_to_string(file).unwrap_or_default();
    text.lines().filter_map(Record::from_line).collect()
}

fn save(file: &Path, all: &[Record]) -> Result<(), String> {
    let mut text = String::from(HEADER);
    for r in all {
        text.push('\n');
        text.push_str(&r.to_line());
    }
    text.push('\n');
    config::write_file(file, &text)
}

pub fn load_history() -> Vec<Record> {
    load(&history_file())
}

/// Two threads that change these files at once could lose a measurement.
static FILES: Mutex<()> = Mutex::new(());

/// Saves what the monitor measured. `update_history` adds it to the right session, even
/// if that is much later.
pub fn keep(measured: &Record) -> Result<(), String> {
    let _turn = FILES.lock();
    let mut waiting = load(&waiting_file());
    waiting.push(measured.clone());
    save(&waiting_file(), &waiting)
}

/// Adds sessions the history does not know yet. Refuses while the game is open.
pub fn update_history(game: &str) -> Result<Vec<Record>, String> {
    let _turn = FILES.lock();
    let logs = read_logs(game)?;
    let mut all = load_history();
    merge(&mut all, &logs, &load(&waiting_file()));
    save(&history_file(), &all)?;
    let _ = fs::remove_file(waiting_file());
    Ok(all)
}

fn merge(all: &mut Vec<Record>, logs: &[Log], measured: &[Record]) {
    for log in logs {
        let new = &log.record;
        if new.rounds == 0 && new.packets == 0 {
            continue; // the game was opened but not played
        }
        let known = all.iter().position(|r| r.start == new.start);
        let i = known.unwrap_or_else(|| {
            all.push(new.clone());
            all.len() - 1
        });
        let rec = &mut all[i];
        // Older versions did not save these two.
        if rec.gpu_ms == 0.0 {
            rec.gpu_ms = new.gpu_ms;
        }
        if rec.work_ms == 0.0 {
            rec.work_ms = new.work_ms;
        }
        let apart = |m: &&Record| Some((seconds(&m.start)? - seconds(&new.start)?).abs());
        let same_game = |m: &&Record| apart(m).is_some_and(|secs| secs <= SAME_GAME_SECS);
        if let Some(m) = measured.iter().filter(same_game).min_by_key(apart) {
            rec.add_measured(m);
        }
    }
    all.sort_by(|a, b| a.start.cmp(&b.start));
}

// ---------------------------------------------------------------- comparing

/// Adds sessions together, so long sessions count more than short ones.
pub fn total<'a>(records: impl Iterator<Item = &'a Record>) -> Record {
    let all: Vec<&Record> = records.collect();
    // A session without a figure (0) must not pull its average down.
    let average = |figure: fn(&Record) -> f64| {
        let known = || all.iter().filter(|r| figure(r) > 0.0);
        let frames: u64 = known().map(|r| r.frames).sum();
        let sum: f64 = known().map(|r| figure(r) * r.frames as f64).sum();
        sum / frames.max(1) as f64
    };
    Record {
        rounds: all.iter().map(|r| r.rounds).sum(),
        round_secs: all.iter().map(|r| r.round_secs).sum(),
        frames: all.iter().map(|r| r.frames).sum(),
        slow_frames: all.iter().map(|r| r.slow_frames).sum(),
        match_secs: all.iter().map(|r| r.match_secs).sum(),
        packets: all.iter().map(|r| r.packets).sum(),
        lost: all.iter().map(|r| r.lost).sum(),
        bursts: all.iter().map(|r| r.bursts).sum(),
        gpu_ms: average(|r| r.gpu_ms),
        work_ms: average(|r| r.work_ms),
        cpu_mhz: average(|r| r.cpu_mhz as f64).round() as u32,
        temp: average(|r| r.temp as f64).round() as u32,
        ..Record::default()
    }
}

/// Packet loss soon after a restart and after a long time without one, in percent.
/// A fresh Wi-Fi connection can change it, so sessions with one are left out.
pub fn loss_by_uptime(all: &[Record]) -> Option<(f64, f64)> {
    let plain = || all.iter().filter(|r| !r.wifi_reconnected && r.packets > 0);
    let fresh = total(plain().filter(|r| r.uptime_h < FRESH_HOURS));
    let stale = total(plain().filter(|r| r.uptime_h > STALE_HOURS));
    (fresh.packets > 0 && stale.packets > 0).then(|| (fresh.loss(), stale.loss()))
}

/// What keeps the FPS from going higher.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Limit {
    Processor,
    GraphicsCard,
    /// An FPS limit or VSync. The PC itself has time left.
    Cap,
}

/// `None` when the figures are missing.
fn limit(r: &Record) -> Option<Limit> {
    if r.fps() == 0.0 || r.gpu_ms == 0.0 || r.work_ms == 0.0 {
        return None;
    }
    let frame_ms = 1000.0 / r.fps();
    Some(if r.gpu_ms > 0.8 * frame_ms {
        Limit::GraphicsCard
    } else if r.work_ms < 0.85 * frame_ms {
        Limit::Cap
    } else {
        Limit::Processor
    })
}

fn limit_text(r: &Record) -> Option<String> {
    let (cpu, gpu) = (r.work_ms, r.gpu_ms);
    Some(match limit(r)? {
        Limit::Processor => format!(
            "The processor limits your FPS: it needs {cpu:.1} ms per frame, the graphics card only \
             {gpu:.1} ms. Low graphics will not help much."
        ),
        Limit::GraphicsCard => format!(
            "The graphics card limits your FPS: it needs {gpu:.1} ms per frame. Lower graphics \
             settings help most."
        ),
        Limit::Cap => "Your PC could run faster. An FPS limit or VSync holds it back.".into(),
    })
}

/// Where does lag come from: before the router (Wi-Fi) or after it?
pub fn weak_spot(r: &Record) -> String {
    // No answer at all means that pings are blocked, not that the line is bad.
    let router_answers = r.router_bad < r.router_sent;
    if r.router_sent < 120 || r.internet_sent < 120 || r.internet_bad >= r.internet_sent {
        return "Not enough ping data to say where lag comes from.".into();
    }
    let many = |bad: u32, sent: u32| bad >= 5 && bad as f64 / sent as f64 >= 0.003;
    let share = |bad: u32, sent: u32| format!("{bad} of {sent} pings were lost or slow");
    if router_answers && many(r.router_bad, r.router_sent) {
        format!(
            "Weak spot: the link from this PC to your router. {}. A LAN cable helps most.",
            share(r.router_bad, r.router_sent)
        )
    } else if many(r.internet_bad, r.internet_sent) {
        format!(
            "Weak spot: the internet line behind your router. {}.",
            share(r.internet_bad, r.internet_sent)
        )
    } else {
        format!(
            "The network looked fine: only {}.",
            share(r.internet_bad, r.internet_sent)
        )
    }
}

/// Starts a new comparison. A change that was never played with is replaced.
pub fn mark_change(changes: &mut Vec<String>, all: &[Record], now: String) {
    let played = |mark: &String| all.iter().any(|r| !r.stopped && r.start >= *mark);
    if changes.last().is_some_and(|mark| !played(mark)) {
        changes.pop();
    }
    changes.push(now);
}

/// What the window shows: a small table and a few plain sentences.
pub struct View {
    pub rows: Vec<[String; 4]>,
    pub notes: String,
}

/// Compares the games since the newest change with those before it, back to the change
/// before that.
pub fn view(all: &[Record], changes: &[String]) -> View {
    let mut marks = changes.iter().rev();
    let (newest, older) = (marks.next(), marks.next());
    let (since, before): (Vec<&Record>, Vec<&Record>) = all
        .iter()
        .filter(|r| !r.stopped && older.is_none_or(|mark| r.start >= *mark))
        .partition(|r| newest.is_some_and(|mark| r.start >= *mark));
    let sums = [&since, &before].map(|part| total(part.iter().copied()));

    let row = |name: &str, show: fn(&Record) -> Option<String>| {
        let cell = |r: Option<&Record>| r.and_then(show).unwrap_or_else(|| "-".into());
        [
            name.to_string(),
            cell(all.last()),
            cell(Some(&sums[0])),
            cell(Some(&sums[1])),
        ]
    };
    let rows = vec![
        row("Average FPS", |r| {
            (r.rounds > 0).then(|| format!("{:.0}", r.fps()))
        }),
        row("Slow frames per minute", |r| {
            (r.rounds > 0).then(|| format!("{:.1}", r.slow_per_min()))
        }),
        row("Packet loss", |r| {
            (r.packets > 0).then(|| format!("{:.3}%", r.loss()))
        }),
        row("Processor speed", |r| {
            (r.cpu_mhz > 0).then(|| format!("{:.2} GHz", r.cpu_mhz as f64 / 1000.0))
        }),
        row("Temperature", |r| {
            (r.temp > 0).then(|| format!("{} °C", r.temp))
        }),
        row("Rounds counted", |r| {
            (r.rounds > 0).then(|| r.rounds.to_string())
        }),
    ];

    let mut lines: Vec<String> = Vec::new();
    lines.extend(all.iter().rev().find_map(limit_text));
    if let Some(r) = all.iter().rev().find(|r| r.boosted) {
        lines.push(weak_spot(r));
        let mut worst = Vec::new();
        if r.cpu_mhz_low > 0 {
            worst.push(format!("{:.1} GHz", r.cpu_mhz_low as f64 / 1000.0));
        }
        worst.push(format!("{:.1} GB free RAM", r.free_mb_low as f64 / 1024.0));
        if r.temp_high > 0 {
            worst.push(format!("{} °C", r.temp_high));
        }
        // Many PCs have no such mode, so there is nothing to say when it was off.
        let mode = match r.performance {
            true => " Performance mode was on.",
            false => "",
        };
        lines.push(format!("Worst moments: {}.{mode}", worst.join(", ")));
        if !r.busiest.is_empty() {
            let busiest = r.busiest.replace("  ", ", ");
            lines.push(format!("Busiest other programs: {busiest}."));
        }
    }
    lines.push(match (newest, sums[0].rounds) {
        (None, _) => {
            "Changed a game setting, the Wi-Fi or a part? Press \"I changed something\" to \
                      compare before and after."
                .into()
        }
        (_, played @ 0..ENOUGH_ROUNDS) => format!(
            "Rounds since your change: {played}. Judge after {ENOUGH_ROUNDS}, which is about three \
             games."
        ),
        _ => "Slow frames are frames below 60 FPS.".into(),
    });
    View {
        rows,
        notes: lines.join("\r\n"),
    }
}

// ---------------------------------------------------------------- --report

pub fn print_all() -> Result<(), String> {
    let logs = read_logs(GAME_EXE)?;
    println!(
        "Start (UTC)          PC on   Rounds   FPS  Below 60/min   Loss     Bursts  Processor  Graphics"
    );
    for log in &logs {
        let r = &log.record;
        println!(
            "{:<19} {:>5.1} h {:>7} {:>6.1} {:>12.1} {:>8.3}% {:>7} {:>7.2} ms {:>6.2} ms",
            r.start,
            r.uptime_h,
            r.rounds,
            r.fps(),
            r.slow_per_min(),
            r.loss(),
            r.bursts,
            r.work_ms,
            r.gpu_ms
        );
    }
    let all = total(logs.iter().map(|l| &l.record));
    println!(
        "\nAll: {} rounds, {:.1} FPS, {:.1} slow frames per minute, {} loss bursts",
        all.rounds,
        all.fps(),
        all.slow_per_min(),
        all.bursts
    );
    if let Some(text) = limit_text(&all) {
        println!("{text}");
    }
    let group = |name: &str, keep: &dyn Fn(f64) -> bool| {
        let m: Vec<&Match> = logs
            .iter()
            .flat_map(|l| &l.matches)
            .filter(|m| keep(m.uptime_h))
            .collect();
        let lost = m.iter().map(|m| m.lost).sum();
        let packets = m.iter().map(|m| m.packets).sum();
        println!(
            "PC on {name}: {} matches, {:.3}% packets lost",
            m.len(),
            percent(lost, packets)
        );
    };
    group("under 8 h ", &|h| h < FRESH_HOURS);
    group("8 to 20 h ", &|h| (FRESH_HOURS..=STALE_HOURS).contains(&h));
    group("over 20 h ", &|h| h > STALE_HOURS);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = include_str!("../tests/sample.log");

    fn sample() -> Log {
        parse(SAMPLE.as_bytes()).unwrap()
    }

    #[test]
    fn reads_rounds_matches_and_bursts() {
        let log = sample();
        let r = &log.record;
        assert_eq!(r.start, "2026.12.23-17.05.30");
        assert!((r.uptime_h - 3844.0 / 3600.0).abs() < 0.001);
        // Three rounds are in the sample. The 12-second one does not count.
        assert_eq!(r.rounds, 2);
        assert_eq!(r.frames, 12110 + 10093);
        assert_eq!(r.slow_frames, (1 + 1 + 36) + (1 + 1 + 4 + 20));
        assert!((r.round_secs - (95.42 + 83.73)).abs() < 0.001);
        let gpu_ms = (1.25 * 12110.0 + 1.75 * 10093.0) / (12110.0 + 10093.0);
        assert!((r.gpu_ms - gpu_ms).abs() < 0.001);
        let work_ms = (8.10 * 12110.0 + 8.90 * 10093.0) / (12110.0 + 10093.0);
        assert!((r.work_ms - work_ms).abs() < 0.001);
        assert_eq!(r.bursts, 2);
        // Two connections are in the sample. The 42-second one does not count.
        assert_eq!(log.matches.len(), 1);
        assert_eq!((r.packets, r.lost), (65249, 32));
        assert!((log.matches[0].uptime_h - 4647.0 / 3600.0).abs() < 0.001);
        assert!((r.loss() - 0.049).abs() < 0.001);
    }

    #[test]
    fn survives_empty_cut_off_and_odd_input() {
        assert!(parse(&b""[..]).is_none());
        assert!(parse(&b"not a log\n[\n[]\n\t\n  ->\n"[..]).is_none());
        for cut in (0..SAMPLE.len()).step_by(97) {
            let _ = parse(&SAMPLE.as_bytes()[..cut]);
        }
        let odd = b"[2026.12.23-17.05.30:052][  0]\xff\xfe\n\t\tTotal Frames: abc\n";
        assert_eq!(parse(&odd[..]).unwrap().record.rounds, 0);
    }

    #[test]
    fn history_lines_survive_a_round_trip() {
        let r = Record {
            boosted: true,
            busiest: "chrome 12%, dwm 8%".into(),
            performance: true,
            stopped: true,
            temp: 88,
            temp_high: 95,
            ..sample().record
        };
        let back = Record::from_line(&r.to_line()).unwrap();
        assert_eq!(back.busiest, "chrome 12%  dwm 8%");
        assert_eq!((back.frames, back.lost), (r.frames, r.lost));
        assert!(back.boosted && back.performance && back.stopped);
        assert_eq!((back.temp, back.temp_high), (88, 95));
        assert!((back.gpu_ms - r.gpu_ms).abs() < 0.001);
        assert!((back.work_ms - r.work_ms).abs() < 0.001);
        assert!(Record::from_line(HEADER).is_none());
        assert!(Record::from_line("2026,1,0").is_none());
        assert!(Record::from_line(&(r.to_line() + ",1")).is_none());
    }

    /// Version 1.0 saved fewer figures, and the first version of the app even less.
    #[test]
    fn older_history_lines_load_and_are_filled_in() {
        let log = sample();
        let line = log.record.to_line();
        let columns: Vec<&str> = line.split(',').collect();
        for count in [OLD_COLUMNS, OLD_COLUMNS + 1] {
            let old = Record::from_line(&columns[..count].join(",")).unwrap();
            assert_eq!((old.frames, old.work_ms), (log.record.frames, 0.0));
            assert_eq!(old.gpu_ms > 0.0, count > OLD_COLUMNS);

            // Not known, so it must not pull the average down.
            let both = total([&old, &log.record].into_iter());
            assert!((both.gpu_ms - log.record.gpu_ms).abs() < 0.001);
            assert!((both.work_ms - log.record.work_ms).abs() < 0.001);
            assert_eq!(total([&old].into_iter()).work_ms, 0.0);

            let mut all = vec![Record {
                boosted: true,
                ..old
            }];
            merge(&mut all, std::slice::from_ref(&log), &[]);
            assert_eq!(all.len(), 1);
            assert!(all[0].boosted && all[0].gpu_ms > 0.0 && all[0].work_ms > 0.0);
        }
    }

    #[test]
    fn reads_and_writes_times() {
        let apart = |a, b| seconds(b).unwrap() - seconds(a).unwrap();
        assert_eq!(apart("2026.12.23-17.05.30", "2026.12.23-17.06.31"), 61);
        assert_eq!(apart("2026.12.31-23.59.59", "2027.01.01-00.00.00"), 1);
        assert_eq!(
            apart("2028.02.28-12.00.00", "2028.03.01-12.00.00"),
            2 * 86400
        );
        assert_eq!(apart("2026.02.28-12.00.00", "2026.03.01-12.00.00"), 86400);
        for odd in ["", "2026.12.23", "2026.12.23-17.05.xx", "1.2.3-4.5.6.7"] {
            assert_eq!(seconds(odd), None, "{odd}");
        }
        let now = utc_now();
        assert_eq!(now.len(), "2026.12.23-17.05.30".len());
        assert!(now.as_str() > "2026.12.23-17.05.30" && seconds(&now).is_some());
    }

    /// Stop can be pressed long before the game is closed, and other games can follow.
    #[test]
    fn a_measurement_finds_its_session_even_later() {
        let log = |start: &str| {
            let mut log = sample();
            log.record.start = start.into();
            log
        };
        let measured = |start: &str, router_sent| Record {
            start: start.into(),
            boosted: true,
            router_sent,
            ..Record::default()
        };
        let mut unplayed = Log::default();
        unplayed.record.start = "2026.12.24-10.59.00".into();
        let logs = [
            log("2026.12.24-09.00.00"),
            unplayed,
            log("2026.12.24-11.00.00"),
            log("2026.12.24-15.00.00"),
        ];
        let mut all = Vec::new();
        merge(&mut all, &logs[..1], &[]);
        let waiting = [
            measured("2026.12.24-10.59.02", 5),
            measured("2026.12.24-11.00.04", 900),
            measured("2026.12.24-13.00.00", 7),
        ];
        merge(&mut all, &logs, &waiting);
        let seen: Vec<_> = all.iter().map(|r| (r.boosted, r.router_sent)).collect();
        assert_eq!(seen, [(false, 0), (true, 900), (false, 0)]);
        assert_eq!(all[1].start, "2026.12.24-11.00.00");
        assert_eq!(
            all[1].frames, logs[2].record.frames,
            "the log's figures stay"
        );

        // The session was already saved without the measurement.
        merge(&mut all, &logs, &[measured("2026.12.24-15.00.03", 44)]);
        let seen: Vec<_> = all.iter().map(|r| r.router_sent).collect();
        assert_eq!(seen, [0, 900, 44]);
    }

    #[test]
    fn compares_the_games_before_and_after_a_change() {
        let cells = |view: &View| {
            view.rows
                .iter()
                .map(|r| r[1..].to_vec())
                .collect::<Vec<_>>()
        };
        let empty = view(&[], &[]);
        assert!(cells(&empty).iter().flatten().all(|cell| cell == "-"));

        let game = |start: &str, faster| {
            let r = sample().record;
            Record {
                start: start.into(),
                frames: r.frames * faster,
                ..r
            }
        };
        let mut all = vec![game("2026.12.20", 9), game("2026.12.21", 1)];
        let fps = |view: View| view.rows[0][1..].join(" ");
        assert_eq!(fps(view(&all[1..], &[])), "124 - 124");
        assert!(view(&all, &[]).notes.contains("I changed something"));

        // The game from before an older change does not count any more.
        let changes = ["2026.12.20-12".to_string(), "2026.12.22".to_string()];
        assert_eq!(fps(view(&all, &changes)), "124 - 124");
        all.push(game("2026.12.23", 2));
        all.push(Record {
            stopped: true,
            ..game("2026.12.24", 5)
        });
        let after = view(&all, &changes);
        let words = "Rounds since your change: 2. Judge after 60";
        assert!(after.notes.contains(words), "{}", after.notes);
        assert_eq!(fps(after), "620 248 124");
        // One long evening is enough. What was stopped early does not count.
        all[2].rounds = 59;
        assert!(view(&all, &changes).notes.contains("Judge after"));
        all[2].rounds = 60;
        assert!(!view(&all, &changes).notes.contains("Judge after"));
    }

    #[test]
    fn a_change_without_a_game_is_replaced() {
        let mut changes = Vec::new();
        mark_change(&mut changes, &[], "2026.12.20".into());
        mark_change(&mut changes, &[], "2026.12.21".into());
        assert_eq!(changes, ["2026.12.21"]);
        let mut game = sample().record; // from 23 December
        game.stopped = true;
        mark_change(&mut changes, &[game.clone()], "2026.12.24".into());
        assert_eq!(changes, ["2026.12.24"]);
        game.stopped = false;
        changes = vec!["2026.12.21".into()];
        mark_change(&mut changes, &[game], "2026.12.24".into());
        assert_eq!(changes, ["2026.12.21", "2026.12.24"]);
    }

    #[test]
    fn says_what_limits_the_fps() {
        let r = |fps, work_ms, gpu_ms| Record {
            round_secs: 1.0,
            frames: fps,
            work_ms,
            gpu_ms,
            ..Record::default()
        };
        assert_eq!(limit(&sample().record), Some(Limit::Processor));
        assert_eq!(limit(&r(133, 8.2, 1.5)), Some(Limit::Processor));
        assert_eq!(limit(&r(60, 6.0, 16.0)), Some(Limit::GraphicsCard));
        assert_eq!(limit(&r(60, 7.0, 3.0)), Some(Limit::Cap));
        assert_eq!(limit(&r(133, 0.0, 1.5)), None);
        assert_eq!(limit(&r(133, 8.2, 0.0)), None);
        assert_eq!(limit(&Record::default()), None);
        let text = limit_text(&r(133, 8.2, 1.5)).unwrap();
        assert!(text.contains("8.2 ms") && text.contains("1.5 ms"), "{text}");
    }

    #[test]
    fn shows_what_the_monitor_measured() {
        let r = Record {
            boosted: true,
            performance: true,
            cpu_mhz: 3612,
            cpu_mhz_low: 3100,
            free_mb_low: 900,
            temp: 88,
            temp_high: 95,
            router_sent: 600,
            internet_sent: 600,
            busiest: "chrome 12%  dwm 8%".into(),
            ..sample().record
        };
        let without = Record {
            performance: false,
            ..r.clone()
        };
        assert!(!view(&[without], &[]).notes.contains("Performance mode"));
        let view = view(&[r], &[]);
        assert_eq!(view.rows[3][1], "3.61 GHz");
        assert_eq!(view.rows[4][1], "88 °C");
        for words in [
            "looked fine",
            "Worst moments: 3.1 GHz, 0.9 GB free RAM, 95 °C. Performance mode was on.",
            "chrome 12%, dwm 8%",
        ] {
            assert!(view.notes.contains(words), "{words} in {}", view.notes);
        }
    }

    #[test]
    fn names_the_weak_spot() {
        let r = |router_sent, router_bad, internet_sent, internet_bad| {
            weak_spot(&Record {
                router_sent,
                router_bad,
                internet_sent,
                internet_bad,
                ..Record::default()
            })
        };
        assert!(r(1800, 12, 1800, 14).contains("to your router. 12 of 1800"));
        assert!(r(1800, 0, 1800, 9).contains("behind your router. 9 of 1800"));
        assert!(r(1800, 1, 1800, 2).contains("fine: only 2 of 1800"));
        assert!(r(50, 5, 50, 5).starts_with("Not enough"));
        assert!(r(1800, 1800, 1800, 2).contains("fine: only 2 of 1800"));
        assert!(r(1800, 1800, 1800, 9).contains("behind your router. 9 of 1800"));
        assert!(r(1800, 0, 1800, 1800).starts_with("Not enough"));
    }
}
