//! Reads VALORANT's own log after the game has closed and turns it into a few numbers.
//! Only performance figures are kept. Names, ids and addresses are never stored.

use crate::{config, launch::GAME_EXE, procs};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

/// Rounds shorter than this are warm-ups and glitches.
const MIN_ROUND_SECS: f64 = 20.0;
/// Shorter connections are loading screens and the practice range.
const MIN_MATCH_SECS: f64 = 240.0;

pub const FRESH_HOURS: f64 = 8.0;
pub const STALE_HOURS: f64 = 20.0;

/// One game session: from starting VALORANT to closing it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Record {
    /// Start time from the log (UTC). Also the key that prevents duplicates.
    pub start: String,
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
    // Until here this was the time for all frames together.
    log.record.gpu_ms /= log.record.frames.max(1) as f64;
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
        "RHI" => {
            if round.open && round.frametime > 0.0 && round.secs > MIN_ROUND_SECS {
                rec.rounds += 1;
                rec.round_secs += round.secs;
                rec.frames += round.frames;
                rec.slow_frames += round.slow;
                rec.gpu_ms += round.gpu_ms * round.frames as f64;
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

fn log_folder() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").unwrap_or_default();
    Path::new(&base).join("VALORANT\\Saved\\Logs")
}

/// All logs VALORANT has kept, oldest first. Refuses while the game may be running.
pub fn read_logs() -> Result<Vec<Log>, String> {
    if procs::is_running(GAME_EXE) != Some(false) {
        return Err("VALORANT is open. The report is made after it closes.".into());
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
cpu_mhz,cpu_mhz_low,free_mb_low,busiest,gpu_ms";
/// The last column came later, so older lines do not have it.
const OLD_COLUMNS: usize = 20;

impl Record {
    fn to_line(&self) -> String {
        format!(
            "{},{},{},{:.2},{},{:.1},{},{},{:.1},{},{},{},{},{},{},{},{},{},{},{},{:.3}",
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
            self.gpu_ms
        )
    }

    fn from_line(line: &str) -> Option<Record> {
        fn get<T: std::str::FromStr>(f: &[&str], i: usize) -> Option<T> {
            f.get(i)?.parse().ok()
        }
        let f: Vec<&str> = line.split(',').collect();
        if f.len() != OLD_COLUMNS && f.len() != HEADER.split(',').count() {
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
        })
    }
}

fn history_file() -> PathBuf {
    config::folder().join("history.csv")
}

pub fn load_history() -> Vec<Record> {
    let text = fs::read_to_string(history_file()).unwrap_or_default();
    text.lines().filter_map(Record::from_line).collect()
}

fn save_history(all: &[Record]) -> Result<(), String> {
    let mut text = String::from(HEADER);
    for r in all {
        text.push('\n');
        text.push_str(&r.to_line());
    }
    text.push('\n');
    config::write_file(&history_file(), &text)
}

/// Adds sessions the history does not know yet. `latest` carries what the monitor
/// measured during the session that just ended.
pub fn update_history(latest: Option<Record>) -> Result<Vec<Record>, String> {
    let logs = read_logs()?;
    let mut all = load_history();
    merge(&mut all, &logs, latest);
    save_history(&all)?;
    Ok(all)
}

fn merge(all: &mut Vec<Record>, logs: &[Log], latest: Option<Record>) {
    let newest = logs.last().map(|l| l.record.start.clone());
    for log in logs {
        if log.record.rounds == 0 && log.record.packets == 0 {
            continue; // the game was opened but not played
        }
        if let Some(known) = all.iter_mut().find(|r| r.start == log.record.start) {
            if known.gpu_ms == 0.0 {
                known.gpu_ms = log.record.gpu_ms; // saved before this figure was kept
            }
            continue;
        }
        let mut rec = log.record.clone();
        if let Some(m) = latest
            .as_ref()
            .filter(|_| Some(&rec.start) == newest.as_ref())
        {
            rec.boosted = true;
            rec.wifi_reconnected = m.wifi_reconnected;
            rec.router_sent = m.router_sent;
            rec.router_bad = m.router_bad;
            rec.internet_sent = m.internet_sent;
            rec.internet_bad = m.internet_bad;
            rec.cpu_mhz = m.cpu_mhz;
            rec.cpu_mhz_low = m.cpu_mhz_low;
            rec.free_mb_low = m.free_mb_low;
            rec.busiest = m.busiest.clone();
        }
        all.push(rec);
    }
    all.sort_by(|a, b| a.start.cmp(&b.start));
}

// ---------------------------------------------------------------- comparing

/// Adds sessions together, so long sessions count more than short ones.
pub fn total<'a>(records: impl Iterator<Item = &'a Record>) -> Record {
    let mut t = Record::default();
    let mut gpu_frames = 0;
    for r in records {
        t.rounds += r.rounds;
        t.round_secs += r.round_secs;
        t.frames += r.frames;
        t.slow_frames += r.slow_frames;
        t.match_secs += r.match_secs;
        t.packets += r.packets;
        t.lost += r.lost;
        t.bursts += r.bursts;
        if r.gpu_ms > 0.0 {
            t.gpu_ms += r.gpu_ms * r.frames as f64;
            gpu_frames += r.frames;
        }
    }
    t.gpu_ms /= gpu_frames.max(1) as f64;
    t
}

/// Packet loss soon after a restart and after a long time without one, in percent.
pub fn loss_by_uptime(all: &[Record]) -> Option<(f64, f64)> {
    let plain = || all.iter().filter(|r| !r.boosted && r.packets > 0);
    let fresh = total(plain().filter(|r| r.uptime_h < FRESH_HOURS));
    let stale = total(plain().filter(|r| r.uptime_h > STALE_HOURS));
    (fresh.packets > 0 && stale.packets > 0).then(|| (fresh.loss(), stale.loss()))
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

/// What the window shows: a small table and a few plain sentences.
pub struct View {
    pub rows: Vec<[String; 4]>,
    pub notes: String,
}

pub fn view(all: &[Record]) -> View {
    let with = total(all.iter().filter(|r| r.boosted));
    let without = total(all.iter().filter(|r| !r.boosted));
    let row = |name: &str, show: fn(&Record) -> Option<String>| {
        let cell = |r: Option<&Record>| r.and_then(show).unwrap_or_else(|| "-".into());
        [
            name.to_string(),
            cell(all.last()),
            cell(Some(&with)),
            cell(Some(&without)),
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
        row("Loss bursts per 10 min", |r| {
            (r.match_secs > 0.0).then(|| format!("{:.1}", r.bursts as f64 / (r.match_secs / 600.0)))
        }),
        row("Graphics card per frame", |r| {
            (r.gpu_ms > 0.0).then(|| format!("{:.2} ms", r.gpu_ms))
        }),
        row("Rounds counted", |r| {
            (r.rounds > 0).then(|| r.rounds.to_string())
        }),
    ];

    let boosted = all.iter().filter(|r| r.boosted).count();
    let notes = match all.iter().rev().find(|r| r.boosted) {
        None => format!(
            "Play with Match Ready once to fill \"With app\". \"Without\" comes from your {} earlier \
             sessions. Slow frames are frames below 60 FPS.",
            all.len()
        ),
        Some(r) => {
            let mut lines = vec![weak_spot(r)];
            if r.cpu_mhz > 0 {
                lines.push(format!(
                    "CPU speed {:.1} GHz (lowest {:.1}). Least free RAM {:.1} GB.",
                    r.cpu_mhz as f64 / 1000.0,
                    r.cpu_mhz_low as f64 / 1000.0,
                    r.free_mb_low as f64 / 1024.0
                ));
            }
            if !r.busiest.is_empty() {
                lines.push(format!(
                    "Busiest other programs: {}.",
                    r.busiest.replace("  ", ", ")
                ));
            }
            if boosted < 3 {
                lines.push("One session can be lucky. Judge after three.".into());
            }
            lines.join("\r\n")
        }
    };
    View { rows, notes }
}

// ---------------------------------------------------------------- --report

pub fn print_all() -> Result<(), String> {
    let logs = read_logs()?;
    println!(
        "Start (UTC)          PC on   Rounds   FPS  Below 60/min   Loss     Bursts  Graphics card"
    );
    for log in &logs {
        let r = &log.record;
        println!(
            "{:<19} {:>5.1} h {:>7} {:>6.1} {:>12.1} {:>8.3}% {:>7} {:>8.2} ms",
            r.start,
            r.uptime_h,
            r.rounds,
            r.fps(),
            r.slow_per_min(),
            r.loss(),
            r.bursts,
            r.gpu_ms
        );
    }
    let all = total(logs.iter().map(|l| &l.record));
    println!(
        "\nAll: {} rounds, {:.1} FPS, {:.1} slow frames per minute, {} loss bursts, graphics card {:.2} ms",
        all.rounds,
        all.fps(),
        all.slow_per_min(),
        all.bursts,
        all.gpu_ms
    );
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
        let mut r = sample().record;
        r.boosted = true;
        r.busiest = "chrome 12%, dwm 8%".into();
        let back = Record::from_line(&r.to_line()).unwrap();
        assert_eq!(back.busiest, "chrome 12%  dwm 8%");
        assert_eq!(
            (back.frames, back.lost, back.boosted),
            (r.frames, r.lost, true)
        );
        assert!((back.gpu_ms - r.gpu_ms).abs() < 0.001);
        assert!(Record::from_line(HEADER).is_none());
        assert!(Record::from_line("2026,1,0").is_none());
    }

    /// The first version of the app did not save the graphics card figure.
    #[test]
    fn older_history_lines_load_and_are_filled_in() {
        let log = sample();
        let line = log.record.to_line();
        let (old_line, _) = line.rsplit_once(',').unwrap();
        assert_eq!(old_line.split(',').count(), OLD_COLUMNS);
        let old = Record::from_line(old_line).unwrap();
        assert_eq!((old.frames, old.gpu_ms), (log.record.frames, 0.0));

        // Not known, so it must not pull the average down.
        let both = total([&old, &log.record].into_iter());
        assert!((both.gpu_ms - log.record.gpu_ms).abs() < 0.001);
        assert_eq!(total([&old].into_iter()).gpu_ms, 0.0);

        let boosted = Record {
            boosted: true,
            ..old
        };
        let mut all = vec![boosted.clone()];
        merge(&mut all, std::slice::from_ref(&log), None);
        let gpu_ms = log.record.gpu_ms;
        assert_eq!(all, [Record { gpu_ms, ..boosted }]);
    }

    #[test]
    fn only_the_newest_session_gets_the_monitor_data() {
        let old = sample();
        let mut new = sample();
        new.record.start = "2026.12.24-10.00.00".into();
        let mut unplayed = Log::default();
        unplayed.record.start = "2026.12.24-09.00.00".into();
        let mut all = Vec::new();
        merge(&mut all, std::slice::from_ref(&old), None);
        let seen = Record {
            router_sent: 900,
            ..Record::default()
        };
        merge(&mut all, &[old, unplayed, new], Some(seen));
        assert_eq!(all.len(), 2);
        assert_eq!((all[0].boosted, all[0].router_sent), (false, 0));
        assert_eq!((all[1].boosted, all[1].router_sent), (true, 900));
    }

    #[test]
    fn compares_with_and_without_the_app() {
        let empty = view(&[]);
        assert!(empty.rows.iter().all(|r| r[1..] == ["-", "-", "-"]));

        let old = sample().record;
        let before = view(std::slice::from_ref(&old));
        assert_eq!(before.rows[0], ["Average FPS", "124", "-", "124"]);
        let gpu = ["Graphics card per frame", "1.48 ms", "-", "1.48 ms"];
        assert_eq!(before.rows[4], gpu);
        assert!(before.notes.contains("1 earlier"));

        let new = Record {
            boosted: true,
            frames: old.frames * 2,
            lost: 0,
            router_sent: 600,
            internet_sent: 600,
            cpu_mhz: 3500,
            ..old.clone()
        };
        let after = view(&[old, new]);
        assert_eq!(after.rows[0], ["Average FPS", "248", "248", "124"]);
        assert_eq!(after.rows[2], ["Packet loss", "0.000%", "0.000%", "0.049%"]);
        assert!(after.notes.contains("looked fine") && after.notes.contains("3.5 GHz"));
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
