//! Runs the finished app from start to end, with small test windows instead of
//! VALORANT and instead of your own programs.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Threading::{
    GetPriorityClass, OpenProcess, TerminateProcess, WaitForSingleObject,
    BELOW_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};

const APP: &str = env!("CARGO_BIN_EXE_match-ready");

/// A folder with test programs. Everything started here is ended with it.
struct Stage {
    folder: PathBuf,
    started: Vec<Child>,
}

impl Stage {
    fn new(name: &str) -> Stage {
        let folder =
            std::env::temp_dir().join(format!("match-ready-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        Stage {
            folder,
            started: Vec::new(),
        }
    }

    fn program(&self, exe: &str) -> PathBuf {
        let dummy = Path::new(APP).with_file_name("examples").join("dummy.exe");
        let path = self.folder.join(exe);
        std::fs::copy(&dummy, &path).unwrap_or_else(|e| panic!("{dummy:?}: {e}"));
        path
    }

    fn open(&mut self, exe: &str, args: &[&str]) -> u32 {
        let path = self.program(exe);
        let child = Command::new(path).args(args).spawn().unwrap();
        let pid = child.id();
        self.started.push(child);
        pid
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        for child in &mut self.started {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// `None` when the program is gone.
fn priority(pid: u32) -> Option<u32> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let class = GetPriorityClass(handle);
        CloseHandle(handle);
        Some(class)
    }
}

/// Ends the helper, which was started by a test program and not by the test itself.
fn end(pid: u32) {
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
        TerminateProcess(handle, 0);
        WaitForSingleObject(handle, 2000);
        CloseHandle(handle);
    }
}

fn wait_for<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "no {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn closes_lowers_plays_and_puts_everything_back() {
    let mut stage = Stage::new("polite");
    let polite = stage.open("vbt-polite.exe", &["--seconds", "90"]);
    let stubborn = stage.open("vbt-stubborn.exe", &["--stubborn", "--seconds", "90"]);
    let worker = stage.open("vbt-worker.exe", &["--helper", "--seconds", "90"]);
    let bystander = stage.open("vbt-bystander.exe", &["--seconds", "90"]);
    let game = stage.program("vbt-game.exe");
    std::thread::sleep(Duration::from_secs(1)); // let the windows appear

    let mut app = Command::new(APP)
        .env("LOCALAPPDATA", &stage.folder)
        .arg("--stand-in")
        .arg(&game)
        .args(["--close", "vbt-polite.exe", "--close", "vbt-stubborn.exe"])
        .args(["--lower", "vbt-worker.exe"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut output = BufReader::new(app.stdout.take().unwrap());
    let mut text = String::new();
    while !text.contains("[started]") {
        assert!(output.read_line(&mut text).unwrap() > 0, "{text}");
    }

    // While the game runs.
    assert_eq!(priority(worker), Some(BELOW_NORMAL_PRIORITY_CLASS));
    let helper = wait_for("helper", || {
        let note = stage.folder.join("vbt-worker.helper");
        std::fs::read_to_string(note).ok()?.parse::<u32>().ok()
    });
    assert_eq!(priority(helper), Some(BELOW_NORMAL_PRIORITY_CLASS));
    assert_eq!(priority(bystander), Some(NORMAL_PRIORITY_CLASS));
    assert_eq!(priority(stubborn), Some(NORMAL_PRIORITY_CLASS));

    output.read_to_string(&mut text).unwrap();
    assert!(app.wait().unwrap().success(), "{text}");
    println!("{text}");

    // After it.
    assert_eq!(priority(worker), Some(NORMAL_PRIORITY_CLASS), "{text}");
    let helper_after = priority(helper);
    end(helper);
    assert_eq!(helper_after, Some(NORMAL_PRIORITY_CLASS), "{text}");
    let polite = stage.started.iter_mut().find(|c| c.id() == polite).unwrap();
    assert!(polite.try_wait().unwrap().is_some(), "still open: {text}");
    let stubborn = stage.started.iter_mut().find(|c| c.id() == stubborn);
    assert!(stubborn.unwrap().try_wait().unwrap().is_none(), "{text}");
    for words in [
        "Closed 1 program,",
        "Still open: vbt-stubborn.",
        "Game closed. Normal priority again for 1 program.",
        "Wi-Fi reconnected: false",
    ] {
        assert!(text.contains(words), "no \"{words}\" in: {text}");
    }
}

#[test]
fn force_ends_only_the_ticked_program_that_refuses() {
    let mut stage = Stage::new("force");
    let stubborn = stage.open("vbt-refuses.exe", &["--stubborn", "--seconds", "90"]);
    let bystander = stage.open("vbt-other.exe", &["--stubborn", "--seconds", "90"]);
    let game = stage.program("vbt-game2.exe");
    std::thread::sleep(Duration::from_secs(1));

    let out = Command::new(APP)
        .env("LOCALAPPDATA", &stage.folder)
        .arg("--stand-in")
        .arg(&game)
        .args(["--close", "vbt-refuses.exe", "--force"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    println!("{text}");
    assert!(
        out.status.success() && text.contains("Closed 1 program,"),
        "{text}"
    );
    assert!(!text.contains("Still open"), "{text}");
    let mut open = |pid| {
        let child = stage.started.iter_mut().find(|c| c.id() == pid).unwrap();
        child.try_wait().unwrap().is_none()
    };
    assert!(!open(stubborn) && open(bystander));
}

#[test]
fn does_nothing_while_the_game_is_already_open() {
    let mut stage = Stage::new("open");
    stage.open("vbt-game3.exe", &["--seconds", "60"]);
    let polite = stage.open("vbt-polite3.exe", &["--seconds", "60"]);
    std::thread::sleep(Duration::from_secs(1));

    let out = Command::new(APP)
        .env("LOCALAPPDATA", &stage.folder)
        .arg("--stand-in")
        .arg(stage.folder.join("vbt-game3.exe"))
        .args(["--close", "vbt-polite3.exe", "--force"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("is already open. Close it first."), "{text}");
    assert_eq!(priority(polite), Some(NORMAL_PRIORITY_CLASS));
}

/// A made-up VALORANT folder, so the real settings file is never used in a test.
struct FakeGame {
    stage: Stage,
    file: PathBuf,
    program: PathBuf,
}

const ACCOUNT: &str = "aaaaaaaa-1111-2222-3333-444444444444";
const GRAPHICS: &str = "[Something]\r\nbUseVSync=False\r\n\r\n[ScalabilityGroups]\r\n\
    sg.ViewDistanceQuality=3\r\nsg.AntiAliasingQuality=3\r\nsg.ShadowQuality=3\r\n\
    sg.GlobalIlluminationQuality=3\r\nsg.ReflectionQuality=3\r\nsg.PostProcessQuality=3\r\n\
    sg.TextureQuality=1\r\nsg.EffectsQuality=3\r\nsg.FoliageQuality=3\r\n\
    sg.ShadingQuality=3\r\n\r\n";
const LOW_GRAPHICS: &str = "[Something]\r\nbUseVSync=False\r\n\r\n[ScalabilityGroups]\r\n\
    sg.ViewDistanceQuality=3\r\nsg.AntiAliasingQuality=0\r\nsg.ShadowQuality=3\r\n\
    sg.GlobalIlluminationQuality=0\r\nsg.ReflectionQuality=0\r\nsg.PostProcessQuality=0\r\n\
    sg.TextureQuality=0\r\nsg.EffectsQuality=3\r\nsg.FoliageQuality=3\r\n\
    sg.ShadingQuality=0\r\n\r\n";

impl FakeGame {
    fn new(name: &str) -> FakeGame {
        let stage = Stage::new(name);
        let config = stage.folder.join("VALORANT\\Saved\\Config");
        let shared = config.join("WindowsClient");
        let own = config.join(format!("{ACCOUNT}-xx\\WindowsClient"));
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::create_dir_all(&own).unwrap();
        let last_player = format!("[UserInfo]\r\nLastKnownUser={ACCOUNT}\r\n");
        std::fs::write(shared.join("RiotLocalMachine.ini"), last_player).unwrap();
        let file = own.join("GameUserSettings.ini");
        std::fs::write(&file, GRAPHICS).unwrap();
        let program = stage.program(&format!("vbt-{name}.exe"));
        FakeGame {
            stage,
            file,
            program,
        }
    }

    /// Runs the app and returns what it said.
    fn app(&self, args: &[&str]) -> String {
        let out = Command::new(APP)
            .args(args)
            .env("LOCALAPPDATA", &self.stage.folder)
            .env("VBT_LOOK_AT", &self.file)
            .env("VBT_SECONDS", "4")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(out.status.success(), "{text}");
        assert!(!text.contains(ACCOUNT), "{text}");
        text
    }

    /// What the stand-in found when it started.
    fn seen(&self) -> String {
        std::fs::read_to_string(self.program.with_extension("seen")).unwrap()
    }

    fn now(&self) -> String {
        let locked = std::fs::metadata(&self.file).unwrap();
        let text = std::fs::read_to_string(&self.file).unwrap();
        format!("locked: {}\n{text}", locked.permissions().readonly())
    }
}

#[test]
fn graphics_are_low_and_locked_before_the_game_starts() {
    let fake = FakeGame::new("graphics");
    let program = fake.program.to_str().unwrap();
    let text = fake.app(&["--stand-in", program, "--low-graphics"]);
    println!("{text}");
    assert!(text.contains("Graphics set to low and locked."), "{text}");
    assert_eq!(fake.seen(), format!("locked: true\n{LOW_GRAPHICS}"));
    assert_eq!(fake.now(), fake.seen(), "still so after the game");

    let text = fake.app(&["--normal-graphics"]);
    assert!(text.contains("Your old graphics are back"), "{text}");
    assert_eq!(fake.now(), format!("locked: false\n{GRAPHICS}"));
}

#[test]
fn a_practice_run_leaves_the_graphics_alone() {
    let fake = FakeGame::new("practice");
    let text = fake.app(&["--stand-in", fake.program.to_str().unwrap()]);
    assert!(!text.contains("raphics"), "{text}");
    assert_eq!(fake.seen(), format!("locked: false\n{GRAPHICS}"));
    assert_eq!(fake.now(), fake.seen());
}
