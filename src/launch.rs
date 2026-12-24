//! The whole run: close, quieten, reconnect, start VALORANT, watch, undo, report.

use crate::apps::{self, wide, App, Outcome};
use crate::config::Config;
use crate::gamefile;
use crate::monitor::Monitor;
use crate::procs;
use crate::report::{self, Record};
use crate::wifi::Wifi;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub const GAME_EXE: &str = "VALORANT-Win64-Shipping.exe";
/// The same words Riot puts in its own VALORANT shortcut.
const RIOT_ARGS: &str = "--launch-product=valorant --launch-patchline=live";

const CLOSE_WAIT: Duration = Duration::from_secs(12);
/// Logging in or updating the game can take a while.
const START_WAIT: Duration = Duration::from_secs(60 * 60);
const LOOK_EVERY: Duration = Duration::from_secs(3);
/// The game must be gone for this long before it counts as closed.
const GONE_FOR: Duration = Duration::from_secs(9);

#[derive(Clone, Debug, Default)]
pub struct Job {
    pub close: Vec<String>,
    pub force: bool,
    pub lower: Vec<String>,
    pub reconnect_wifi: bool,
    pub low_graphics: bool,
    /// Another program to use instead of VALORANT, for testing.
    pub stand_in: Option<PathBuf>,
}

/// Turns the choices into one run. Only a program that was `shown` with a tick is
/// closed. Everything else that is `open` right now gets a lower priority.
pub fn plan(config: &Config, shown: &[App], open: &[App], uptime_h: f64) -> Job {
    let names = |apps: &[App]| apps.iter().map(|app| app.exe.clone()).collect::<Vec<_>>();
    let mut close = names(shown);
    close.retain(|exe| config.close.contains(exe));
    let mut lower = names(open);
    lower.retain(|exe| !close.contains(exe) && !config.keep_priority.contains(exe));
    Job {
        close,
        force: config.force_close,
        lower,
        reconnect_wifi: uptime_h >= config.long_uptime_hours,
        low_graphics: config.low_graphics,
        stand_in: None,
    }
}

/// `1 program`, `2 programs`
fn programs(count: usize) -> String {
    format!("{count} program{}", if count == 1 { "" } else { "s" })
}

pub enum Event {
    Status(String),
    GameStarted,
}

pub struct Done {
    pub message: String,
    /// What the monitor measured. `None` if the game never started.
    pub measured: Option<Record>,
}

/// Where Riot says its client is installed.
pub fn riot_client() -> Result<PathBuf, String> {
    let base = std::env::var_os("ProgramData").unwrap_or_default();
    let file = Path::new(&base).join("Riot Games\\RiotClientInstalls.json");
    let text = std::fs::read_to_string(&file)
        .map_err(|_| "Riot Client was not found. Is VALORANT installed?".to_string())?;
    riot_client_from(&text)
        .filter(|p| p.is_file())
        .ok_or_else(|| "Riot Client was not found. Open it once and try again.".into())
}

fn riot_client_from(json: &str) -> Option<PathBuf> {
    let json: serde_json::Value = serde_json::from_str(json).ok()?;
    ["rc_default", "rc_live"]
        .iter()
        .filter_map(|key| json.get(key)?.as_str())
        .map(|p| PathBuf::from(p.replace('/', "\\")))
        .find(|p| {
            p.is_absolute()
                && p.file_name()
                    .is_some_and(|f| f.eq_ignore_ascii_case("RiotClientServices.exe"))
        })
}

/// Starts a program the way a double-click does. No handle comes back to us.
fn start(program: &Path, args: &str) -> Result<(), String> {
    let folder = program.parent().unwrap_or(Path::new(""));
    let code = unsafe {
        ShellExecuteW(
            null_mut(),
            wide("open").as_ptr(),
            wide(&program.to_string_lossy()).as_ptr(),
            wide(args).as_ptr(),
            wide(&folder.to_string_lossy()).as_ptr(),
            SW_SHOWNORMAL,
        )
    } as usize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!("Windows could not start it (code {code})."))
    }
}

/// Everything that must be undone. Dropping it undoes it, whatever way the run ends.
struct Boost {
    lowered: apps::Lowered,
    wifi: Option<Wifi>,
}

impl Boost {
    /// Returns how many programs got their normal priority back.
    fn undo(&mut self) -> usize {
        self.wifi = None; // turns background scanning back on
        apps::restore(&std::mem::take(&mut self.lowered))
    }
}

impl Drop for Boost {
    fn drop(&mut self) {
        self.undo();
    }
}

pub fn run(job: &Job, stop: &AtomicBool, tell: &dyn Fn(Event)) -> Result<Done, String> {
    let say = |text: &str| tell(Event::Status(text.trim_start().to_string()));
    let stopped = || stop.load(Ordering::Relaxed);
    let (program, args) = match &job.stand_in {
        Some(p) => (p.clone(), ""),
        None => (riot_client()?, RIOT_ARGS),
    };
    let game = match &job.stand_in {
        Some(p) => p.file_name().unwrap_or_default().to_string_lossy().into(),
        None => GAME_EXE.to_string(),
    };
    // Never touch the network or other programs in the middle of a match.
    if procs::is_running(&game) != Some(false) {
        let name = match &job.stand_in {
            Some(_) => &game,
            None => "VALORANT",
        };
        return Err(format!("{name} is already open. Close it first."));
    }

    let mut notes: Vec<String> = Vec::new();
    if !job.close.is_empty() {
        say("Closing the programs you ticked...");
        let used = apps::ram_mb(&job.close);
        let results = apps::close(&job.close, job.force, CLOSE_WAIT);
        let open: Vec<&str> = results
            .iter()
            .filter(|(_, o)| *o == Outcome::StillOpen)
            .map(|(exe, _)| exe.trim_end_matches(".exe"))
            .collect();
        notes.push(format!(
            "Closed {}, {} MB of RAM freed.",
            programs(results.len() - open.len()),
            used.saturating_sub(apps::ram_mb(&job.close))
        ));
        if !open.is_empty() {
            notes.push(format!("Still open: {}.", open.join(", ")));
        }
    }

    let mut wifi = Wifi::connected();
    let mut reconnected = false;
    if let Some(w) = wifi.as_ref().filter(|_| job.reconnect_wifi && !stopped()) {
        say("Reconnecting Wi-Fi...");
        match w.reconnect() {
            Ok(secs) => {
                reconnected = true;
                notes.push(format!("Wi-Fi reconnected in {secs:.0} s."));
            }
            Err(why) => notes.push(format!("Wi-Fi reconnect: {why}")),
        }
    }
    if let Some(w) = &mut wifi {
        if !w.set_quiet(true) {
            notes.push("Windows did not allow pausing Wi-Fi scans (skipped).".into());
        }
    }
    let mut boost = Boost {
        lowered: apps::lower(&job.lower),
        wifi,
    };

    if stopped() {
        return Ok(Done {
            message: "Stopped. Everything is back to normal.".into(),
            measured: None,
        });
    }
    if job.low_graphics {
        // The game reads its settings when it starts, so this comes right before it.
        notes.push(match gamefile::apply() {
            Ok(change) => change.text().into(),
            Err(why) => format!("Graphics were not changed: {why}"),
        });
    }
    start(&program, args)?;
    say(&format!("{} Waiting for the game...", notes.join(" ")));
    if !wait_for_start(&game, &stopped) {
        boost.undo();
        return Ok(Done {
            message: "The game did not start. Everything is back to normal.".into(),
            measured: None,
        });
    }

    tell(Event::GameStarted);
    say(&format!(
        "{} The game is running. Have fun!",
        notes.join(" ")
    ));
    let monitor = Monitor::start(&game);
    wait_for_end(&game, &stopped);
    let mut measured = monitor.finish();
    measured.boosted = true;
    measured.wifi_reconnected = reconnected;
    let restored = boost.undo();
    let mut message = String::from(if stopped() {
        "Stopped."
    } else {
        "Game closed."
    });
    if restored > 0 {
        message += &format!(" Normal priority again for {}.", programs(restored));
    }
    Ok(Done {
        message,
        measured: Some(measured),
    })
}

fn wait_for_start(game: &str, stopped: &dyn Fn() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < START_WAIT {
        if procs::is_running(game) == Some(true) {
            return true;
        }
        if !pause(stopped) {
            return false;
        }
    }
    false
}

fn wait_for_end(game: &str, stopped: &dyn Fn() -> bool) {
    let mut last_seen = Instant::now();
    while last_seen.elapsed() < GONE_FOR {
        // No answer from Windows counts as "still running".
        if procs::is_running(game) != Some(false) {
            last_seen = Instant::now();
        }
        if !pause(stopped) {
            return;
        }
    }
}

/// Waits a moment. Returns `false` as soon as the user presses Stop.
fn pause(stopped: &dyn Fn() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < LOOK_EVERY {
        if stopped() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    true
}

/// Adds the finished session to the history and returns the whole history.
pub fn save_session(done: &Done) -> Result<Vec<Record>, String> {
    report::update_history(done.measured.clone())
}

/// `--dry-run`: says what would happen and changes nothing.
pub fn describe(job: &Job) -> String {
    let list = |names: &[String]| match names {
        [] => "nothing".to_string(),
        _ => names.join(", "),
    };
    let graphics = match job.low_graphics {
        true => gamefile::describe(),
        false => "nothing".into(),
    };
    let command = match riot_client() {
        Ok(p) => format!("\"{}\" {RIOT_ARGS}", p.display()),
        Err(why) => why,
    };
    format!(
        "Would close:           {}\nForce close:           {}\nWould lower priority:  {}\n\
         Would reconnect Wi-Fi: {}\nWould set graphics:    {graphics}\n\
         Would start:           {command}\nWould watch for:       {GAME_EXE}",
        list(&job.close),
        if job.force { "yes" } else { "no" },
        list(&job.lower),
        if job.reconnect_wifi { "yes" } else { "no" },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_riot_client() {
        let json =
            r#"{"patchlines":{},"rc_default":"C:/Riot Games/Riot Client/RiotClientServices.exe"}"#;
        assert_eq!(
            riot_client_from(json),
            Some("C:\\Riot Games\\Riot Client\\RiotClientServices.exe".into())
        );
    }

    #[test]
    fn starts_nothing_but_the_riot_client() {
        for json in [
            r#"{"rc_default":"C:/Temp/other.exe"}"#,
            r#"{"rc_default":"RiotClientServices.exe"}"#,
            r#"{"rc_default":5}"#,
            "{}",
            "not json",
        ] {
            assert_eq!(riot_client_from(json), None, "{json}");
        }
    }

    #[test]
    fn plans_only_what_was_ticked() {
        let app = |exe: &str| App {
            exe: exe.into(),
            title: exe.into(),
            ram_mb: 1,
            has_window: true,
        };
        let open = [app("chrome.exe"), app("code.exe"), app("discord.exe")];
        let mut config = Config::default();
        let job = plan(&config, &open, &open, 3.0);
        assert!(job.close.is_empty() && !job.force && !job.reconnect_wifi);
        assert!(!job.low_graphics);
        assert_eq!(job.lower, ["chrome.exe", "code.exe"]);

        config.close = vec!["chrome.exe".into(), "not-open.exe".into()];
        config.low_graphics = true;
        let job = plan(&config, &open, &open, 26.0);
        assert_eq!(job.close, ["chrome.exe"]);
        assert_eq!(job.lower, ["code.exe"]);
        assert!(job.reconnect_wifi && job.low_graphics);

        // Chrome was opened after the list was made, so its tick was not on screen.
        let job = plan(&config, &open[1..], &open, 3.0);
        assert!(job.close.is_empty());
        assert_eq!(job.lower, ["chrome.exe", "code.exe"]);
    }

    #[test]
    fn stop_ends_the_waiting_quickly() {
        let start = Instant::now();
        assert!(!wait_for_start("no-such-game.exe", &|| true));
        wait_for_end("no-such-game.exe", &|| true);
        assert!(start.elapsed() < Duration::from_secs(1));
    }
}
