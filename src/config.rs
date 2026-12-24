//! Your saved choices, in %LOCALAPPDATA%\MatchReady\config.json.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Programs to close before the game, by file name.
    pub close: Vec<String>,
    /// End ticked programs that ignore a normal close. Unsaved work is lost.
    pub force_close: bool,
    /// Voice and recording programs keep their normal priority.
    pub keep_priority: Vec<String>,
    /// Advise a restart, and reconnect Wi-Fi, when the PC has been on this long.
    pub long_uptime_hours: f64,
    /// Switch the laptop's performance mode on for the game. See cooling.rs.
    pub performance_mode: bool,
    /// When the user changed something, as in `report::utc_now`. The report compares the
    /// games before and after the newest one.
    pub changes: Vec<String>,
    /// Version 1.0 could set VALORANT's graphics to low. If this is on, the old graphics
    /// have to come back. See gamefile.rs.
    pub low_graphics: bool,
}

impl Default for Config {
    fn default() -> Self {
        let keep = [
            "discord.exe",
            "discordptb.exe",
            "discordcanary.exe",
            "obs64.exe",
            "streamlabs obs.exe",
            "medal.exe",
            "ts3client_win64.exe",
            "teamspeak.exe",
        ];
        Config {
            close: Vec::new(),
            force_close: false,
            keep_priority: keep.map(String::from).to_vec(),
            long_uptime_hours: 12.0,
            performance_mode: false,
            changes: Vec::new(),
            low_graphics: false,
        }
    }
}

const FOLDER: &str = "MatchReady";
/// What the app was called before version 1.0.
const OLD_FOLDER: &str = "ValoBoost";

fn base() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").unwrap_or_default().into()
}

pub fn folder() -> PathBuf {
    base().join(FOLDER)
}

/// Takes over the folder from before the app was renamed. The old graphics settings are
/// saved in it, so the app must not go on without it.
pub fn move_old_folder() -> Result<(), String> {
    move_old_folder_in(&base())
}

fn move_old_folder_in(base: &Path) -> Result<(), String> {
    let (old, new) = (base.join(OLD_FOLDER), base.join(FOLDER));
    if new.exists() || !old.exists() {
        return Ok(());
    }
    fs::rename(old, new).map_err(|e| {
        format!("Your settings from Valo Boost could not be moved: {e}\nClose Valo Boost and try again.")
    })
}

fn file() -> PathBuf {
    folder().join("config.json")
}

/// A missing or damaged file gives the defaults, which close nothing.
pub fn load() -> Config {
    fs::read_to_string(file())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save(config: &Config) -> Result<(), String> {
    let text = serde_json::to_string_pretty(config).map_err(|e| e.to_string())?;
    write_file(&file(), &text)
}

/// Writes next to the old file first, so a crash cannot leave half a file. Messages
/// give only the file name, because a folder can be named after the player's account.
pub fn write_file(path: &Path, text: &str) -> Result<(), String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let fail = |e: std::io::Error| format!("Could not save {name}: {e}");
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(fail)?;
    }
    let part = path.with_extension("part");
    let done = fs::write(&part, text).and_then(|()| fs::rename(&part, path));
    if done.is_err() {
        let _ = fs::remove_file(&part);
    }
    done.map_err(fail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_close_nothing() {
        let c = Config::default();
        assert!(c.close.is_empty() && !c.force_close);
    }

    #[test]
    fn performance_mode_is_off_until_chosen_and_low_graphics_is_remembered() {
        let old = r#"{"close":[],"force_close":false,"low_graphics":true}"#;
        let config: Config = serde_json::from_str(old).unwrap();
        assert!(config.low_graphics && !config.performance_mode && config.changes.is_empty());
        assert!(!Config::default().low_graphics && !Config::default().performance_mode);
    }

    #[test]
    fn takes_over_the_old_folder_but_never_overwrites_the_new_one() {
        let base = std::env::temp_dir().join(format!("match-ready-move-{}", std::process::id()));
        let (old, new) = (base.join(OLD_FOLDER), base.join(FOLDER));
        assert_eq!(move_old_folder_in(&base), Ok(()));
        assert!(!new.exists(), "a new user gets no folder from this");

        fs::create_dir_all(&old).unwrap();
        let files = ["config.json", "history.csv", "game-settings-12345678.ini"];
        for name in files {
            fs::write(old.join(name), name).unwrap();
        }
        assert_eq!(move_old_folder_in(&base), Ok(()));
        assert!(!old.exists());
        for name in files {
            assert_eq!(fs::read_to_string(new.join(name)).unwrap(), name);
        }

        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("config.json"), "older").unwrap();
        assert_eq!(move_old_folder_in(&base), Ok(()));
        let kept = fs::read_to_string(new.join("config.json")).unwrap();
        assert_eq!(kept, "config.json");
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn old_or_partial_files_still_load() {
        let c: Config = serde_json::from_str(r#"{"close":["chrome.exe"],"unknown":1}"#).unwrap();
        assert_eq!(c.close, ["chrome.exe"]);
        assert_eq!(c.long_uptime_hours, 12.0);
        assert!(!c.low_graphics);
        assert!(c.keep_priority.contains(&"discord.exe".to_string()));
    }

    #[test]
    fn replaces_a_file_in_one_step() {
        let dir = std::env::temp_dir().join(format!("match-ready-test-{}", std::process::id()));
        let path = dir.join("x.json");
        write_file(&path, "one").unwrap();
        write_file(&path, "two").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "two");
        assert!(!path.with_extension("part").exists());

        // A folder is in the way, so this cannot work. Nothing may be left behind.
        let blocked = dir.join("y.json");
        fs::create_dir_all(blocked.join("inside")).unwrap();
        let why = write_file(&blocked, "three").unwrap_err();
        assert!(why.starts_with("Could not save y.json: "), "{why}");
        assert!(!blocked.with_extension("part").exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
