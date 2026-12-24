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

// ---------------------------------------------------------------- performance mode

/// What a made-up laptop writes down: its profile and its switch. See cooling.rs.
const NORMAL: &str = "151 0";
const PERFORMANCE: &str = "171 1";

/// Runs the app with a stand-in game on a made-up laptop.
fn on_laptop(stage: &Stage, game: &str, mode: &str) -> Command {
    let laptop = stage.folder.join("laptop.txt");
    std::fs::write(&laptop, mode).unwrap();
    let mut app = Command::new(APP);
    app.env("LOCALAPPDATA", &stage.folder)
        .env("VBT_LAPTOP", &laptop)
        .env("VBT_LOOK_AT", &laptop)
        .arg("--stand-in")
        .arg(stage.program(game))
        .arg("--performance");
    app
}

fn mode(stage: &Stage) -> String {
    std::fs::read_to_string(stage.folder.join("laptop.txt")).unwrap()
}

#[test]
fn performance_mode_is_on_only_while_the_game_runs() {
    let stage = Stage::new("fast");
    let out = on_laptop(&stage, "vbt-fast.exe", NORMAL).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    println!("{text}");
    assert!(out.status.success(), "{text}");
    let seen = std::fs::read_to_string(stage.folder.join("vbt-fast.seen")).unwrap();
    assert_eq!(seen, format!("locked: false\n{PERFORMANCE}"));
    assert_eq!(mode(&stage), NORMAL);
    for words in [
        "Performance mode is on",
        "Game closed. Performance mode is off again.",
        "Performance mode: true",
    ] {
        assert!(text.contains(words), "no \"{words}\" in: {text}");
    }
}

/// Like "End task" in Task Manager. The app cannot clean up, so its helper has to.
#[test]
fn the_old_mode_comes_back_when_the_app_is_ended() {
    let stage = Stage::new("ended");
    let mut app = on_laptop(&stage, "vbt-ended.exe", NORMAL)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut output = BufReader::new(app.stdout.take().unwrap());
    let mut text = String::new();
    while !text.contains("[started]") {
        assert!(output.read_line(&mut text).unwrap() > 0, "{text}");
    }
    assert_eq!(mode(&stage), PERFORMANCE);
    app.kill().unwrap();
    app.wait().unwrap();
    wait_for("old mode", || (mode(&stage) == NORMAL).then_some(()));
    // The stand-in closes by itself. Then its folder can go.
    std::thread::sleep(Duration::from_secs(8));
}

#[test]
fn the_game_starts_as_usual_if_the_laptop_refuses() {
    let stage = Stage::new("refuses");
    let odd = "151 0 refuses";
    let out = on_laptop(&stage, "vbt-refused.exe", odd).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    for words in [
        "Performance mode stays off: the laptop refused it.",
        "Game closed.",
        "Performance mode: false",
    ] {
        assert!(text.contains(words), "no \"{words}\" in: {text}");
    }
    assert_eq!(mode(&stage), odd);
}

// ---------------------------------------------------------------- the report

/// After Stop the game is still open, so its log cannot be read yet. The measurement has to
/// wait and then find the right log.
#[test]
fn a_measurement_waits_for_its_log() {
    let stage = Stage::new("waits");
    let own = stage.folder.join("MatchReady");
    let play = |game: &str| {
        let out = Command::new(APP)
            .env("LOCALAPPDATA", &stage.folder)
            .env("VBT_SECONDS", "2")
            .arg("--stand-in")
            .arg(stage.program(game))
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let text = play("vbt-first.exe");
    assert!(text.contains("Not in the report yet: "), "{text}");
    let waiting = std::fs::read_to_string(own.join("waiting.csv")).unwrap();
    let start = waiting.lines().nth(1).unwrap().split(',').next().unwrap();

    // Now the log of that session can be read, next to an older one.
    let sample = std::fs::read_to_string("tests/sample.log").unwrap();
    let logs = stage.folder.join("VALORANT\\Saved\\Logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(logs.join("ShooterGame-old.log"), &sample).unwrap();
    let new = sample.replace("2026.12.23-17.05.30", start);
    assert_ne!(new, sample);
    std::fs::write(logs.join("ShooterGame.log"), new).unwrap();
    let text = play("vbt-second.exe");
    assert!(!text.contains("Not in the report yet"), "{text}");

    let history = std::fs::read_to_string(own.join("history.csv")).unwrap();
    let lines: Vec<Vec<&str>> = history.lines().map(|l| l.split(',').collect()).collect();
    let column = |name: &str| lines[0].iter().position(|c| *c == name).unwrap();
    let (boosted, frames, pings) = (column("boosted"), column("frames"), column("internet_sent"));
    assert_eq!(lines.len(), 3, "{history}");
    assert_eq!((lines[1][boosted], lines[1][pings]), ("0", "0"));
    assert_eq!((lines[2][0], lines[2][boosted]), (start, "1"));
    assert_eq!(lines[2][frames], lines[1][frames]);
    assert_ne!(lines[2][pings], "0", "{history}");
    assert!(!own.join("waiting.csv").exists());
}

// ---------------------------------------------------------------- old graphics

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
        let own = config.join(format!("{ACCOUNT}-xx\\WindowsClient"));
        std::fs::create_dir_all(&own).unwrap();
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
fn brings_back_the_graphics_that_version_1_0_changed() {
    let fake = FakeGame::new("graphics");
    // Exactly what version 1.0 left behind, including the name it gave to its copy.
    let mix = |hash: u32, byte: u8| (hash ^ byte as u32).wrapping_mul(0x0100_0193);
    let code = format!("{ACCOUNT}-xx").bytes().fold(0x811C_9DC5, mix);
    let own = fake.stage.folder.join("MatchReady");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join(format!("game-settings-{code:08x}.ini")), GRAPHICS).unwrap();
    std::fs::write(own.join("config.json"), r#"{"low_graphics":true}"#).unwrap();
    std::fs::write(&fake.file, LOW_GRAPHICS).unwrap();
    let mut marks = std::fs::metadata(&fake.file).unwrap().permissions();
    marks.set_readonly(true);
    std::fs::set_permissions(&fake.file, marks).unwrap();

    let text = fake.app(&["--normal-graphics"]);
    assert!(text.contains("Your old graphics are back"), "{text}");
    assert_eq!(fake.now(), format!("locked: false\n{GRAPHICS}"));
    let config = std::fs::read_to_string(own.join("config.json")).unwrap();
    assert!(config.contains(r#""low_graphics": false"#), "{config}");
    assert_eq!(std::fs::read_dir(&own).unwrap().count(), 1);
}

#[test]
fn a_practice_run_leaves_the_graphics_alone() {
    let fake = FakeGame::new("practice");
    let text = fake.app(&["--stand-in", fake.program.to_str().unwrap()]);
    assert!(!text.contains("raphics"), "{text}");
    assert_eq!(fake.seen(), format!("locked: false\n{GRAPHICS}"));
    assert_eq!(fake.now(), fake.seen());
}
