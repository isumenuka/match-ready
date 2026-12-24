//! Low graphics in VALORANT's own settings file, because the user asked for it.
//!
//! This is the only file that may change something that belongs to VALORANT: six
//! quality lines and the read-only mark of one text file, and only while the game is
//! closed. A folder on the way there is named after the account, so messages from here
//! never contain a path.

use crate::{config, launch::GAME_EXE, procs};
use std::cmp::Reverse;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

const SETTINGS: &str = "WindowsClient\\GameUserSettings.ini";
const SECTION: &str = "[ScalabilityGroups]";
/// View distance, shadows, effects and foliage are not in this list, because they can
/// change how well you see enemies.
const LINES: [&str; 6] = [
    "sg.AntiAliasingQuality",
    "sg.GlobalIlluminationQuality",
    "sg.ReflectionQuality",
    "sg.PostProcessQuality",
    "sg.TextureQuality",
    "sg.ShadingQuality",
];
/// Start of the name of a saved copy in our own folder.
const SAVED: &str = "game-settings-";
const LOW: &str = "0";
const ALL_LOW: [&str; LINES.len()] = [LOW; LINES.len()];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// The file was still low and locked.
    Nothing,
    /// The first time. The old values were saved.
    First,
    /// Something had changed or unlocked the file since the last time.
    Again,
}

impl Change {
    pub fn text(self) -> &'static str {
        match self {
            Change::Nothing => "Graphics are still low and locked.",
            Change::First => "Graphics set to low and locked.",
            Change::Again => "The settings file had been changed: low and locked again.",
        }
    }
}

/// Sets the graphics of whoever played last to low and locks the file.
pub fn apply() -> Result<Change, String> {
    refuse_if_open(procs::is_running(GAME_EXE))?;
    apply_in(&valorant(), &config::folder())
}

/// Brings the old values back and unlocks the file, for every account that was changed.
/// Returns how many files that were.
pub fn undo() -> Result<usize, String> {
    refuse_if_open(procs::is_running(GAME_EXE))?;
    undo_in(&valorant(), &config::folder())
}

/// What the uninstaller has to know before it removes the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Farewell {
    /// The file is as it was before the app, or was never changed.
    Clean,
    GameIsOpen,
    /// The file could not be changed back.
    Failed,
}

/// Brings the old graphics back for the last time. `in_use` says if low graphics is
/// switched on. Without that and without a saved copy, a locked file is not ours.
pub fn undo_for_good(in_use: bool) -> Farewell {
    let running = procs::is_running(GAME_EXE);
    undo_for_good_in(running, in_use, &valorant(), &config::folder())
}

fn undo_for_good_in(running: Option<bool>, in_use: bool, game: &Path, own: &Path) -> Farewell {
    if !in_use && !has_saved_copy(own) {
        Farewell::Clean
    } else if refuse_if_open(running).is_err() {
        Farewell::GameIsOpen
    } else if undo_in(game, own).is_err() {
        Farewell::Failed
    } else {
        Farewell::Clean
    }
}

fn has_saved_copy(own: &Path) -> bool {
    let mut files = fs::read_dir(own).into_iter().flatten().flatten();
    files.any(|f| f.file_name().to_string_lossy().starts_with(SAVED))
}

/// Says what `apply` would do, and changes nothing.
pub fn describe() -> String {
    describe_in(&valorant(), &config::folder()).unwrap_or_else(|why| why)
}

fn valorant() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").unwrap_or_default();
    Path::new(&base).join("VALORANT\\Saved\\Config")
}

/// No answer from Windows counts as "open".
fn refuse_if_open(running: Option<bool>) -> Result<(), String> {
    match running {
        Some(false) => Ok(()),
        _ => Err("VALORANT is open. Close it first.".into()),
    }
}

// ---------------------------------------------------------------- finding the file

/// One account's settings file, and where its old version is kept.
struct Account {
    folder: String,
    file: PathBuf,
    saved: PathBuf,
}

/// Every account that has played on this PC.
fn accounts(game: &Path, own: &Path) -> Vec<Account> {
    let folders = fs::read_dir(game).into_iter().flatten().flatten();
    folders
        .map(|entry| {
            let folder = entry.file_name().to_string_lossy().into_owned();
            Account {
                file: entry.path().join(SETTINGS),
                saved: own.join(format!("{SAVED}{}.ini", code(&folder))),
                folder,
            }
        })
        .filter(|account| account.file.is_file())
        .collect()
}

/// Only whoever played last. The folder is called `<account>-<region>`.
fn last_player(game: &Path, own: &Path) -> Result<Vec<Account>, String> {
    let note = fs::read_to_string(game.join("WindowsClient\\RiotLocalMachine.ini"));
    let note = note.unwrap_or_default();
    let name = note
        .lines()
        .find_map(|line| line.strip_prefix("LastKnownUser="))
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| format!("{name}-"));
    let mut found = accounts(game, own);
    found.retain(|a| name.as_ref().is_some_and(|name| a.folder.starts_with(name)));
    if found.is_empty() {
        return Err("VALORANT's settings file was not found. Play once, then try again.".into());
    }
    Ok(found)
}

/// Stands for an account in our own folder, so its id is not written down there.
fn code(folder: &str) -> String {
    let mix = |hash: u32, byte: u8| (hash ^ byte as u32).wrapping_mul(0x0100_0193);
    format!("{:08x}", folder.bytes().fold(0x811C_9DC5, mix))
}

// ---------------------------------------------------------------- the six lines

/// Where the six values are in the text. `None` unless each line is there exactly once.
fn find(text: &str) -> Option<Vec<Range<usize>>> {
    let mut found = [const { None }; LINES.len()];
    let (mut end, mut inside) = (0, false);
    for line in text.split_inclusive('\n') {
        let start = end;
        end += line.len();
        let line = line.trim_end();
        if line.starts_with('[') {
            inside = line == SECTION;
        }
        let key = line.split('=').next().unwrap_or_default();
        let Some(i) = LINES.iter().position(|name| inside && *name == key) else {
            continue;
        };
        let value = start + key.len() + 1..start + line.len();
        if value.is_empty() || found[i].replace(value).is_some() {
            return None;
        }
    }
    found.into_iter().collect()
}

fn values(text: &str) -> Option<Vec<&str>> {
    Some(find(text)?.into_iter().map(|spot| &text[spot]).collect())
}

/// The same text with other values in the six lines. Everything else stays as it is.
fn with_values(text: &str, new: &[&str]) -> Option<String> {
    let mut spots: Vec<_> = find(text)?.into_iter().zip(new).collect();
    spots.sort_by_key(|(spot, _)| Reverse(spot.start)); // back to front keeps positions right
    let mut text = text.to_string();
    for (spot, value) in spots {
        text.replace_range(spot, value);
    }
    Some(text)
}

// ---------------------------------------------------------------- changing the file

const UNKNOWN: &str = "VALORANT's settings file looks different than expected.";

fn read(file: &Path) -> Result<String, String> {
    fs::read_to_string(file).map_err(|_| UNKNOWN.to_string())
}

fn is_locked(file: &Path) -> bool {
    fs::metadata(file).is_ok_and(|m| m.permissions().readonly())
}

fn lock(file: &Path, on: bool) -> Result<(), String> {
    let set = || {
        let mut marks = fs::metadata(file)?.permissions();
        marks.set_readonly(on);
        fs::set_permissions(file, marks)
    };
    set().map_err(|e: std::io::Error| format!("Windows did not allow it: {e}"))
}

/// Writes the file and leaves it locked or unlocked. If that fails, the old lock
/// comes back.
fn replace(file: &Path, text: &str, locked: bool) -> Result<(), String> {
    let before = is_locked(file);
    let done = lock(file, false)
        .and_then(|()| config::write_file(file, text))
        .and_then(|()| lock(file, locked));
    if done.is_err() {
        let _ = lock(file, before);
    }
    done
}

fn apply_in(game: &Path, own: &Path) -> Result<Change, String> {
    let mut change = Change::Nothing;
    for account in last_player(game, own)? {
        let text = read(&account.file)?;
        let low = with_values(&text, &ALL_LOW).ok_or(UNKNOWN)?;
        let first = !account.saved.exists();
        if !first && low == text && is_locked(&account.file) {
            continue;
        }
        if first {
            config::write_file(&account.saved, &text)?;
        }
        replace(&account.file, &low, true)?;
        change = if first { Change::First } else { Change::Again };
    }
    Ok(change)
}

fn undo_in(game: &Path, own: &Path) -> Result<usize, String> {
    let mut count = 0;
    for account in accounts(game, own) {
        let saved = fs::read_to_string(&account.saved).ok();
        if saved.is_none() && !is_locked(&account.file) {
            continue; // never changed by this app
        }
        let text = read(&account.file)?;
        let old = match &saved {
            Some(old) => values(old).ok_or(UNKNOWN)?,
            // Low and locked, but the saved copy is gone. Then at least unlock it.
            None if with_values(&text, &ALL_LOW).as_ref() == Some(&text) => ALL_LOW.to_vec(),
            None => continue,
        };
        let text = with_values(&text, &old).ok_or(UNKNOWN)?;
        replace(&account.file, &text, false)?;
        let _ = fs::remove_file(&account.saved);
        count += 1;
    }
    Ok(count)
}

fn describe_in(game: &Path, own: &Path) -> Result<String, String> {
    let mut lines = 0;
    let mut locked = true;
    for account in last_player(game, own)? {
        let text = read(&account.file)?;
        let now = values(&text).ok_or(UNKNOWN)?;
        lines += now.iter().filter(|value| **value != LOW).count();
        locked &= is_locked(&account.file);
    }
    Ok(match (lines, locked) {
        (0, true) => "nothing, they are low and locked".into(),
        (0, false) => "lock the settings file, they are low".into(),
        _ => format!("{lines} lines to low, then lock the settings file"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;

    const LAST: &str = "aaaaaaaa-1111-2222-3333-444444444444";
    const OTHER: &str = "bbbbbbbb-1111-2222-3333-444444444444";
    /// Built like the real file: Windows line ends, and an empty line at the end.
    const TEXT: &str = "[/Script/ShooterGame.ShooterGameUserSettings]\r\n\
        bShouldLetterbox=False\r\nbUseVSync=False\r\nResolutionSizeX=1920\r\n\
        sg.TextureQuality=2\r\nFrameRateLimit=0.000000\r\n\r\n[ScalabilityGroups]\r\n\
        sg.ViewDistanceQuality=3\r\nsg.AntiAliasingQuality=3\r\nsg.ShadowQuality=3\r\n\
        sg.GlobalIlluminationQuality=3\r\nsg.ReflectionQuality=3\r\nsg.PostProcessQuality=3\r\n\
        sg.TextureQuality=1\r\nsg.EffectsQuality=3\r\nsg.FoliageQuality=3\r\n\
        sg.ShadingQuality=3\r\n\r\n[/Script/Engine.GameUserSettings]\r\n\
        bUseDesiredScreenHeight=False\r\n\r\n";

    /// A made-up PC with two accounts. The real folders are never used in a test.
    struct Pc {
        root: PathBuf,
        game: PathBuf,
        own: PathBuf,
    }

    impl Pc {
        fn new(test: &str) -> Pc {
            let name = format!("match-ready-file-{test}-{}", std::process::id());
            let root = std::env::temp_dir().join(name);
            let (game, own) = (root.join("Config"), root.join("MatchReady"));
            let pc = Pc { root, game, own };
            for file in [pc.file(LAST), pc.file(OTHER), pc.game.join(SETTINGS)] {
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(file, TEXT).unwrap();
            }
            pc.set_last_player(&format!("[UserInfo]\r\nLastKnownUser={LAST}\r\n"));
            pc
        }

        fn set_last_player(&self, text: &str) {
            let note = self.game.join("WindowsClient\\RiotLocalMachine.ini");
            fs::write(note, text).unwrap();
        }

        fn file(&self, account: &str) -> PathBuf {
            self.game.join(format!("{account}-xx")).join(SETTINGS)
        }

        fn text(&self) -> String {
            fs::read_to_string(self.file(LAST)).unwrap()
        }

        /// What another program could do to the file.
        fn meddle(&self, text: impl AsRef<[u8]>) {
            lock(&self.file(LAST), false).unwrap();
            fs::write(self.file(LAST), text).unwrap();
        }

        fn apply(&self) -> Result<Change, String> {
            apply_in(&self.game, &self.own)
        }

        fn undo(&self) -> Result<usize, String> {
            undo_in(&self.game, &self.own)
        }

        fn describe(&self) -> String {
            describe_in(&self.game, &self.own).unwrap_or_else(|why| why)
        }

        /// Names of the files in our own folder.
        fn saved(&self) -> Vec<String> {
            let files = fs::read_dir(&self.own).into_iter().flatten().flatten();
            files
                .map(|f| f.file_name().to_string_lossy().into_owned())
                .collect()
        }

        fn leftovers(&self) -> bool {
            self.file(LAST).with_extension("part").exists()
        }
    }

    impl Drop for Pc {
        fn drop(&mut self) {
            for account in [LAST, OTHER] {
                let _ = lock(&self.file(account), false);
            }
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn changes_exactly_the_six_lines() {
        let low = with_values(TEXT, &ALL_LOW).unwrap();
        let (old, new): (Vec<_>, Vec<_>) = (TEXT.split('\n').collect(), low.split('\n').collect());
        assert_eq!(old.len(), new.len());
        let changed: Vec<_> = old.iter().zip(&new).filter(|(a, b)| a != b).collect();
        let changed: Vec<_> = changed.iter().map(|(_, new)| **new).collect();
        assert_eq!(changed, LINES.map(|name| format!("{name}=0\r")));
        for kept in ["ViewDistance", "Shadow", "Effects", "Foliage"] {
            assert!(
                low.contains(&format!("\r\nsg.{kept}Quality=3\r\n")),
                "{kept}"
            );
        }
        // The same name in another section is something else.
        assert!(low.contains("sg.TextureQuality=2\r\n"));
        assert_eq!(with_values(&low, &values(TEXT).unwrap()).unwrap(), TEXT);
    }

    #[test]
    fn locks_the_file_and_brings_back_the_same_bytes() {
        let pc = Pc::new("same");
        assert_eq!(pc.describe(), "6 lines to low, then lock the settings file");
        assert_eq!(pc.apply(), Ok(Change::First));
        assert_eq!(pc.text(), with_values(TEXT, &ALL_LOW).unwrap());
        assert!(is_locked(&pc.file(LAST)) && !pc.leftovers());
        assert!(fs::write(pc.file(LAST), "x").is_err(), "the lock must hold");
        assert_eq!(pc.describe(), "nothing, they are low and locked");
        assert_eq!(pc.apply(), Ok(Change::Nothing));

        assert_eq!(pc.undo(), Ok(1));
        assert_eq!(pc.text(), TEXT);
        assert!(!is_locked(&pc.file(LAST)) && !pc.leftovers());
        assert!(pc.saved().is_empty());
        assert_eq!(pc.undo(), Ok(0));
        assert_eq!(pc.apply(), Ok(Change::First));
    }

    #[test]
    fn repairs_the_file_and_never_forgets_the_first_values() {
        let pc = Pc::new("repair");
        pc.apply().unwrap();
        // The game got around the lock: other graphics and another resolution.
        let other = TEXT
            .replace("Quality=3", "Quality=2")
            .replace("1920", "1280");
        pc.meddle(&other);
        assert_eq!(pc.apply(), Ok(Change::Again));
        assert_eq!(pc.text(), with_values(&other, &ALL_LOW).unwrap());
        assert!(is_locked(&pc.file(LAST)));
        // Only the lock is gone.
        lock(&pc.file(LAST), false).unwrap();
        assert_eq!(pc.describe(), "lock the settings file, they are low");
        assert_eq!(pc.apply(), Ok(Change::Again));
        assert!(is_locked(&pc.file(LAST)));

        assert_eq!(pc.undo(), Ok(1));
        let first = values(TEXT).unwrap();
        assert_eq!(pc.text(), with_values(&other, &first).unwrap());
        assert!(pc.text().contains("ResolutionSizeX=1280\r\n"));
    }

    #[test]
    fn touches_only_the_last_player() {
        let pc = Pc::new("player");
        pc.apply().unwrap();
        for file in [pc.file(OTHER), pc.game.join(SETTINGS)] {
            assert_eq!(fs::read_to_string(&file).unwrap(), TEXT);
            assert!(!is_locked(&file));
        }
        // Then the other account plays. Undo must bring back both.
        pc.set_last_player(&format!("[UserInfo]\r\nLastKnownUser={OTHER}\r\n"));
        assert_eq!(pc.apply(), Ok(Change::First));
        assert!(is_locked(&pc.file(LAST)) && is_locked(&pc.file(OTHER)));
        assert_eq!(pc.undo(), Ok(2));
        for account in [LAST, OTHER] {
            assert_eq!(fs::read_to_string(pc.file(account)).unwrap(), TEXT);
            assert!(!is_locked(&pc.file(account)));
        }
    }

    #[test]
    fn changes_nothing_when_the_file_looks_different() {
        let pc = Pc::new("odd");
        let odd: [Vec<u8>; 7] = [
            "".into(),
            TEXT.replace("[ScalabilityGroups]", "[Something]").into(),
            TEXT.replace("sg.ShadingQuality=3\r\n", "").into(),
            TEXT.replace("sg.ShadingQuality=3", "sg.ShadingQuality")
                .into(),
            TEXT.replace("sg.ShadingQuality=3", "sg.ShadingQuality=")
                .into(),
            TEXT.replace("sg.EffectsQuality=3", "sg.ShadingQuality=3")
                .into(),
            TEXT.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        ];
        for (i, text) in odd.iter().enumerate() {
            pc.meddle(text);
            assert_eq!(pc.apply(), Err(UNKNOWN.into()), "odd text {i}");
            assert_eq!(pc.describe(), UNKNOWN);
            assert_eq!(&fs::read(pc.file(LAST)).unwrap(), text, "odd text {i}");
            assert!(!is_locked(&pc.file(LAST)) && !pc.leftovers());
            assert!(pc.saved().is_empty());
        }
    }

    #[test]
    fn says_so_when_there_is_no_file() {
        let pc = Pc::new("missing");
        for note in ["", "LastKnownUser=\r\n", "LastKnownUser=somebody-else\r\n"] {
            pc.set_last_player(note);
            assert!(pc.apply().unwrap_err().contains("was not found"), "{note}");
        }
        assert_eq!(pc.text(), TEXT);
        let nowhere = pc.root.join("nowhere");
        assert!(apply_in(&nowhere, &pc.own).is_err());
        assert_eq!(undo_in(&nowhere, &pc.own), Ok(0));
        assert!(!nowhere.exists() && pc.saved().is_empty());
    }

    #[test]
    fn an_open_game_is_refused() {
        assert!(refuse_if_open(Some(false)).is_ok());
        assert!(refuse_if_open(Some(true)).is_err());
        assert!(refuse_if_open(None).is_err(), "unknown counts as open");
    }

    /// While another program holds the file, it cannot be replaced.
    #[test]
    fn a_failed_change_leaves_the_file_as_it_was() {
        let pc = Pc::new("held");
        let read_only_for_others = 1;
        let hold = || {
            let mut how = OpenOptions::new();
            how.read(true).share_mode(read_only_for_others);
            how.open(pc.file(LAST)).unwrap()
        };
        let held = hold();
        let why = pc.apply().unwrap_err();
        assert!(
            why.starts_with("Could not save GameUserSettings.ini"),
            "{why}"
        );
        assert!(!why.contains(LAST));
        assert!(!is_locked(&pc.file(LAST)) && !pc.leftovers());
        assert_eq!(pc.text(), TEXT);
        drop(held);

        pc.apply().unwrap();
        let held = hold();
        assert!(pc.undo().is_err());
        assert!(is_locked(&pc.file(LAST)) && !pc.leftovers());
        drop(held);
        assert_eq!(pc.undo(), Ok(1));
        assert_eq!(pc.text(), TEXT);
    }

    #[test]
    fn unlocks_even_when_the_saved_copy_is_gone() {
        let pc = Pc::new("copy");
        pc.apply().unwrap();
        fs::remove_dir_all(&pc.own).unwrap();
        assert_eq!(pc.undo(), Ok(1));
        assert!(!is_locked(&pc.file(LAST)));
        // A file that the user locked, with other values, is not ours to unlock.
        pc.meddle(TEXT);
        lock(&pc.file(LAST), true).unwrap();
        assert_eq!(pc.undo(), Ok(0));
        assert!(is_locked(&pc.file(LAST)));
    }

    #[test]
    fn the_uninstaller_leaves_the_file_as_it_was() {
        let pc = Pc::new("farewell");
        let bye = |running, in_use| undo_for_good_in(running, in_use, &pc.game, &pc.own);
        // Never used: a file that the user made low and locked stays that way.
        pc.meddle(with_values(TEXT, &ALL_LOW).unwrap());
        lock(&pc.file(LAST), true).unwrap();
        assert_eq!(bye(Some(true), false), Farewell::Clean);
        assert!(is_locked(&pc.file(LAST)));

        pc.meddle(TEXT);
        pc.apply().unwrap();
        for running in [Some(true), None] {
            assert_eq!(bye(running, true), Farewell::GameIsOpen);
            assert!(is_locked(&pc.file(LAST)) && pc.saved().len() == 1);
        }
        pc.meddle("something else");
        assert_eq!(bye(Some(false), true), Farewell::Failed);
        assert_eq!(pc.saved().len(), 1, "the copy is still needed");

        pc.meddle(with_values(TEXT, &ALL_LOW).unwrap());
        lock(&pc.file(LAST), true).unwrap();
        // The saved copy alone is enough reason, whatever the settings say.
        assert_eq!(bye(Some(false), false), Farewell::Clean);
        assert_eq!(pc.text(), TEXT);
        assert!(!is_locked(&pc.file(LAST)) && pc.saved().is_empty());
    }

    #[test]
    fn the_account_is_not_written_down() {
        let pc = Pc::new("private");
        pc.apply().unwrap();
        let saved = pc.saved();
        assert_eq!(saved.len(), 1);
        assert_eq!(
            saved[0],
            format!("game-settings-{}.ini", code(&format!("{LAST}-xx")))
        );
        assert!(!saved[0].contains("aaaaaaaa"));
        assert_ne!(code("a"), code("b"));
    }
}
