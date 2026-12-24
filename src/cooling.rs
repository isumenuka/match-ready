//! The laptop's own performance mode, which Dell calls G-Mode: loud fans and a faster
//! processor. Normally a key switches it, but that key needs Dell's program.
//!
//! Only an administrator may switch it. So this program starts itself a second time, after
//! a yes in the Windows prompt. That helper does three things: switch the mode on, wait
//! until the app is done or gone, and bring the old mode back. It takes no orders, because
//! its pipe goes only from the helper to the app. It touches the laptop's firmware and
//! nothing else, and above all no game.

use crate::apps::wide;
use crate::checks;
use std::collections::hash_map::RandomState;
use std::fs::File;
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, BufReader, Write};
use std::mem::{size_of, size_of_val, zeroed};
use std::os::windows::io::FromRawHandle;
use std::process::ExitCode;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};
use windows::core::{w, Error, BSTR, HRESULT, HSTRING, VARIANT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoInitializeSecurity, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED, EOAC_NONE, RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WbemLocator, WBEM_E_NOT_FOUND,
    WBEM_FLAG_CONNECT_USE_MAX_WAIT, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_WBEM_COMPLETE,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_CANCELLED, ERROR_PIPE_CONNECTED, HANDLE, HWND,
    INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_OUTBOUND,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::{
    ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
    SHELLEXECUTEINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

/// Starts the program as the helper. The name of the pipe comes after it.
pub const HELPER: &str = "--performance-helper";

/// Starting the helper and switching the mode takes about a second.
const ANSWER_WAIT: Duration = Duration::from_secs(20);
/// The helper brings the old mode back within this time after the app let go.
const GOODBYE_MS: u32 = 10_000;
/// How often the helper looks if the app is still there.
const LOOK_EVERY: Duration = Duration::from_millis(500);

// ---------------------------------------------------------------- in the app

/// Performance mode is on for as long as this exists.
pub struct PerformanceMode {
    helper: HANDLE,
    /// The helper brings the old mode back when this closes. Windows closes it as well
    /// when the app crashes or is ended.
    pipe: Option<BufReader<File>>,
}

/// Shows the Windows prompt, in front of `window`, and switches performance mode on.
pub fn switch_on(window: isize) -> Result<PerformanceMode, String> {
    if !available() {
        return Err("the app cannot switch it on this PC.".into());
    }
    if checks::plugged_in() == Some(false) && !is_pretend() {
        return Err("it needs the charger.".into());
    }
    // The standard library mixes its hash maps with random numbers from Windows.
    let name = format!("{:016x}", RandomState::new().build_hasher().finish());
    let mut mode = PerformanceMode {
        helper: start_helper(&name, window)?,
        pipe: None,
    };
    let (send, answer) = mpsc::channel();
    thread::spawn(move || send.send(listen(&name)));
    let answer = answer.recv_timeout(ANSWER_WAIT).ok().flatten();
    let (pipe, text) = answer.ok_or("the laptop did not answer.")?;
    mode.pipe = Some(pipe);
    match text.trim_end() {
        "on" => Ok(mode),
        why => Err(why.into()),
    }
}

impl PerformanceMode {
    pub fn is_on(&self) -> bool {
        unsafe { WaitForSingleObject(self.helper, 0) == WAIT_TIMEOUT }
    }

    /// Brings the old mode back. `false` if it may still be on.
    pub fn switch_off(mut self) -> bool {
        self.pipe = None;
        let mut code = 1;
        unsafe {
            WaitForSingleObject(self.helper, GOODBYE_MS);
            GetExitCodeProcess(self.helper, &mut code) != 0 && code == 0
        }
    }
}

impl Drop for PerformanceMode {
    fn drop(&mut self) {
        self.pipe = None;
        unsafe {
            WaitForSingleObject(self.helper, GOODBYE_MS);
            CloseHandle(self.helper);
        }
    }
}

fn start_helper(name: &str, window: isize) -> Result<HANDLE, String> {
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    let program = wide(&program.to_string_lossy());
    let words = wide(&format!("{HELPER} {name}"));
    // Windows asks the user first. A made-up laptop needs no administrator.
    let verb = wide(if is_pretend() { "open" } else { "runas" });
    unsafe {
        let mut how: SHELLEXECUTEINFOW = zeroed();
        how.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        how.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
        how.hwnd = window as HWND;
        how.lpVerb = verb.as_ptr();
        how.lpFile = program.as_ptr();
        how.lpParameters = words.as_ptr();
        how.nShow = SW_HIDE;
        if ShellExecuteExW(&mut how) != 0 && !how.hProcess.is_null() {
            return Ok(how.hProcess);
        }
        Err(match GetLastError() {
            ERROR_CANCELLED => "you did not choose Yes in the Windows prompt.".into(),
            code => format!("Windows could not start the helper (code {code})."),
        })
    }
}

/// Waits for the helper's pipe and its first line.
fn listen(name: &str) -> Option<(BufReader<File>, String)> {
    let start = Instant::now();
    let mut pipe = loop {
        match File::open(pipe_path(name)) {
            Ok(pipe) => break BufReader::new(pipe),
            Err(_) if start.elapsed() < ANSWER_WAIT => thread::sleep(Duration::from_millis(50)),
            Err(_) => return None,
        }
    };
    let mut line = String::new();
    pipe.read_line(&mut line).ok().filter(|bytes| *bytes > 0)?;
    Some((pipe, line))
}

// ---------------------------------------------------------------- in the helper

fn pipe_path(name: &str) -> String {
    format!("\\\\.\\pipe\\MatchReady-{name}")
}

/// The helper's whole life. The exit code is 0 when the old mode is back.
pub fn help(name: &str) -> ExitCode {
    let Some(mut pipe) = open_pipe(name) else {
        return ExitCode::FAILURE;
    };
    let laptop = match laptop() {
        Ok(laptop) => laptop,
        Err(why) => {
            let _ = writeln!(pipe, "{why}");
            return ExitCode::FAILURE;
        }
    };
    let old = match switch(&*laptop) {
        Ok(old) => old,
        Err(why) => {
            let _ = writeln!(pipe, "{why}");
            return ExitCode::FAILURE;
        }
    };
    // Writing fails as soon as the app has closed its end, for whatever reason.
    let mut there = pipe.write_all(b"on\n").is_ok();
    while there {
        thread::sleep(LOOK_EVERY);
        there = pipe.write_all(b".").is_ok();
    }
    for _ in 0..3 {
        if old.set(&*laptop).is_ok() {
            return ExitCode::SUCCESS;
        }
        thread::sleep(LOOK_EVERY);
    }
    ExitCode::FAILURE
}

/// Creates the pipe and waits for the app to open it.
fn open_pipe(name: &str) -> Option<File> {
    if name.len() != 16 || !name.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let connected = Arc::new(AtomicBool::new(false));
    let seen = connected.clone();
    thread::spawn(move || {
        thread::sleep(ANSWER_WAIT);
        if !seen.load(Ordering::Relaxed) {
            std::process::exit(1); // the app is gone already, and nothing was switched
        }
    });
    unsafe {
        let pipe = CreateNamedPipeW(
            wide(&pipe_path(name)).as_ptr(),
            PIPE_ACCESS_OUTBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            256,
            0,
            0,
            null(),
        );
        if pipe == INVALID_HANDLE_VALUE {
            return None;
        }
        let file = File::from_raw_handle(pipe);
        let ok = ConnectNamedPipe(pipe, null_mut()) != 0 || GetLastError() == ERROR_PIPE_CONNECTED;
        connected.store(ok, Ordering::Relaxed);
        ok.then_some(file)
    }
}

// ---------------------------------------------------------------- the mode

/// A question to the firmware is a method and a number. The answer is a number.
trait Firmware {
    fn call(&self, method: &str, input: u32) -> Result<u32, String>;
}

/// The two highest numbers mean that the firmware does not know the question.
fn ask(laptop: &dyn Firmware, method: &str, input: u32) -> Result<u32, String> {
    match laptop.call(method, input)? {
        0xFFFF_FFFE.. => Err("the laptop refused it.".into()),
        answer => Ok(answer),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Mode {
    profile: u8,
    game_shift: bool,
}

const PERFORMANCE: Mode = Mode {
    profile: 0xAB,
    game_shift: true,
};

impl Mode {
    fn now(laptop: &dyn Firmware) -> Result<Mode, String> {
        Ok(Mode {
            profile: ask(laptop, "Thermal_Information", 0x0B)? as u8,
            game_shift: ask(laptop, "GameShiftStatus", 0x02)? != 0,
        })
    }

    /// In the same order as the Linux driver for these laptops.
    fn set(self, laptop: &dyn Firmware) -> Result<(), String> {
        if Mode::now(laptop)?.game_shift != self.game_shift {
            ask(laptop, "GameShiftStatus", 0x01)?;
        }
        ask(laptop, "Thermal_Control", 0x01 | (self.profile as u32) << 8)?;
        if Mode::now(laptop)? != self {
            return Err("the laptop did not switch.".into());
        }
        Ok(())
    }
}

/// Switches performance mode on and returns the mode to go back to.
fn switch(laptop: &dyn Firmware) -> Result<Mode, String> {
    let mut old = Mode::now(laptop)?;
    if old == PERFORMANCE {
        // Left on by the key, or by a helper that was ended. After the game comes normal mode.
        old = Mode {
            profile: ask(laptop, "Thermal_Information", 0x0A)? as u8,
            game_shift: false,
        };
    }
    if let Err(why) = PERFORMANCE.set(laptop) {
        let _ = old.set(laptop);
        return Err(why);
    }
    Ok(old)
}

// ---------------------------------------------------------------- the real laptop

const CLASS: &str = "AWCCWmiMethodFunction";

/// The laptops that have this mode, as Windows names them. The Linux driver for the same
/// firmware has the same list. Other models may have the class above, but not the mode.
const MODELS: [&str; 11] = [
    "G3",
    "G5",
    "Dell G15",
    "Dell G16",
    "Alienware m16 R1",
    "Alienware m18",
    "Alienware x16",
    "Alienware 16 Area-51",
    "Alienware 16 Aurora",
    "Alienware 16X Aurora",
    "Alienware 18 Area-51",
];

fn has_the_mode(maker: &str, model: &str) -> bool {
    let is = |name: &str| {
        let rest = model.strip_prefix(name);
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
    };
    // Other makers use names like "G5" as well.
    matches!(maker, "Dell Inc." | "Alienware")
        && MODELS.iter().any(|name| is(name))
        && !is("Alienware m16 R1 AMD")
}

/// What the maker wrote into this PC, for example `Dell Inc.` and `G5 5505`. Read only.
fn maker_and_model() -> Option<(String, String)> {
    let read = |name: &str| {
        let mut text = [0u16; 128];
        let mut bytes = size_of_val(&text) as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                wide("HARDWARE\\DESCRIPTION\\System\\BIOS").as_ptr(),
                wide(name).as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                text.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        let text = String::from_utf16_lossy(&text);
        let text = text.split('\0').next().unwrap_or_default().trim();
        (status == 0).then(|| text.to_string())
    };
    Some((read("SystemManufacturer")?, read("SystemProductName")?))
}

/// Does this PC have a performance mode that the app can switch? Needs no administrator.
pub fn available() -> bool {
    if is_pretend() {
        return true;
    }
    if !maker_and_model().is_some_and(|(maker, model)| has_the_mode(&maker, &model)) {
        return false;
    }
    unsafe {
        if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
            return false;
        }
        let found = connect().and_then(|wmi| class(&wmi)).is_ok();
        CoUninitialize();
        found
    }
}

/// Connects to WMI, the part of Windows that passes questions on to the firmware.
unsafe fn connect() -> windows::core::Result<IWbemServices> {
    // WMI wants to act with the rights of its caller. This works once per program, so a
    // second call fails, and that is fine.
    let _ = CoInitializeSecurity(
        None,
        -1,
        None,
        None,
        RPC_C_AUTHN_LEVEL_DEFAULT,
        RPC_C_IMP_LEVEL_IMPERSONATE,
        None,
        EOAC_NONE,
        None,
    );
    let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
    let (place, none) = (BSTR::from("ROOT\\WMI"), BSTR::new());
    let wait = WBEM_FLAG_CONNECT_USE_MAX_WAIT.0;
    locator.ConnectServer(&place, &none, &none, &none, wait, &none, None)
}

unsafe fn class(wmi: &IWbemServices) -> windows::core::Result<IWbemClassObject> {
    let mut class = None;
    let how = WBEM_FLAG_RETURN_WBEM_COMPLETE;
    wmi.GetObject(&BSTR::from(CLASS), how, None, Some(&mut class), None)?;
    class.ok_or_else(not_found)
}

fn not_found() -> Error {
    Error::from_hresult(HRESULT(WBEM_E_NOT_FOUND.0))
}

struct Laptop {
    wmi: IWbemServices,
    class: IWbemClassObject,
    device: BSTR,
}

impl Laptop {
    /// COM stays on until the helper ends.
    unsafe fn find() -> windows::core::Result<Laptop> {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let wmi = connect()?;
        let class = class(&wmi)?;
        let list = wmi.CreateInstanceEnum(&BSTR::from(CLASS), WBEM_FLAG_FORWARD_ONLY, None)?;
        let (mut found, mut count) = ([None], 0);
        list.Next(5000, &mut found, &mut count).ok()?;
        let [device] = found;
        let mut path = VARIANT::default();
        device
            .ok_or_else(not_found)?
            .Get(w!("__RELPATH"), 0, &mut path, None, None)?;
        Ok(Laptop {
            wmi,
            class,
            device: BSTR::try_from(&path)?,
        })
    }

    unsafe fn run(&self, method: &str, input: u32) -> windows::core::Result<u32> {
        let mut form = None;
        self.class
            .GetMethod(&HSTRING::from(method), 0, &mut form, null_mut())?;
        let form = form.ok_or_else(not_found)?.SpawnInstance(0)?;
        form.Put(w!("arg2"), 0, &VARIANT::from(input as i32), 0)?;
        let mut answer = None;
        self.wmi.ExecMethod(
            &self.device,
            &BSTR::from(method),
            WBEM_FLAG_RETURN_WBEM_COMPLETE,
            None,
            &form,
            Some(&mut answer),
            None,
        )?;
        let mut number = VARIANT::default();
        answer
            .ok_or_else(not_found)?
            .Get(w!("argr"), 0, &mut number, None, None)?;
        Ok(i32::try_from(&number)? as u32)
    }
}

impl Firmware for Laptop {
    fn call(&self, method: &str, input: u32) -> Result<u32, String> {
        unsafe { self.run(method, input) }.map_err(|e| format!("Windows did not allow it: {e}"))
    }
}

fn laptop() -> Result<Box<dyn Firmware>, String> {
    #[cfg(debug_assertions)]
    if let Some(file) = pretend::file() {
        return Ok(Box::new(pretend::Laptop(file)));
    }
    let real = unsafe { Laptop::find() };
    Ok(Box::new(real.map_err(|e| {
        format!("the laptop could not be reached: {e}")
    })?))
}

// ---------------------------------------------------------------- a made-up laptop

fn is_pretend() -> bool {
    #[cfg(debug_assertions)]
    return pretend::file().is_some();
    #[cfg(not(debug_assertions))]
    false
}

/// For tests: a text file with the profile and the switch, for example `151 0`. The
/// finished app does not contain this, so nobody can point its helper to a file.
#[cfg(debug_assertions)]
mod pretend {
    use super::Firmware;
    use std::fs;
    use std::path::PathBuf;

    pub fn file() -> Option<PathBuf> {
        std::env::var_os("VBT_LAPTOP").map(PathBuf::from)
    }

    pub struct Laptop(pub PathBuf);

    impl Firmware for Laptop {
        fn call(&self, method: &str, input: u32) -> Result<u32, String> {
            let text = fs::read_to_string(&self.0).map_err(|e| e.to_string())?;
            let words: Vec<&str> = text.split_whitespace().collect();
            let number = |i: usize| words[i].parse::<u32>().unwrap();
            let (profile, shift) = (number(0), number(1));
            let refuses = words.get(2) == Some(&"refuses");
            let save = |profile: u32, shift: u32| {
                let rest = if refuses { " refuses" } else { "" };
                crate::config::write_file(&self.0, &format!("{profile} {shift}{rest}"))
            };
            match (method, input & 0xFF) {
                ("Thermal_Information", 0x0A) => Ok(151),
                ("Thermal_Information", 0x0B) => Ok(profile),
                ("GameShiftStatus", 0x02) => Ok(shift),
                ("GameShiftStatus", 0x01) => save(profile, 1 - shift).map(|()| 1 - shift),
                ("Thermal_Control", 0x01) if !refuses => save(input >> 8, shift).map(|()| 0),
                _ => Ok(u32::MAX),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A made-up laptop with this text, which is gone after the test.
    fn with_laptop(text: &str, test: impl Fn(&dyn Firmware, &dyn Fn() -> String)) {
        let name = format!("match-ready-laptop-{:?}", thread::current().id());
        let name = format!("{name}-{}", std::process::id());
        let file = std::env::temp_dir().join(name);
        fs::write(&file, text).unwrap();
        let now = || fs::read_to_string(&file).unwrap();
        test(&pretend::Laptop(file.clone()), &now);
        fs::remove_file(&file).unwrap();
    }

    #[test]
    fn switches_on_and_brings_the_old_mode_back() {
        for old in ["151 0", "160 0", "0 1"] {
            with_laptop(old, |laptop, now| {
                let before = switch(laptop).unwrap();
                assert_eq!(now(), "171 1");
                before.set(laptop).unwrap();
                assert_eq!(now(), old);
            });
        }
    }

    #[test]
    fn ends_in_normal_mode_if_it_was_already_on() {
        with_laptop("171 1", |laptop, now| {
            let before = switch(laptop).unwrap();
            assert_eq!(now(), "171 1");
            before.set(laptop).unwrap();
            assert_eq!(now(), "151 0");
        });
    }

    #[test]
    fn a_laptop_that_refuses_stays_as_it_was() {
        with_laptop("151 0 refuses", |laptop, now| {
            assert_eq!(switch(laptop), Err("the laptop refused it.".into()));
            assert_eq!(now(), "151 0 refuses");
        });
    }

    #[test]
    fn the_helper_opens_only_its_own_kind_of_pipe() {
        for name in ["", "x", "..\\..\\0123456789", "0123456789abcdef0"] {
            assert!(open_pipe(name).is_none(), "{name}");
        }
        assert_eq!(pipe_path("12"), "\\\\.\\pipe\\MatchReady-12");
    }

    /// The app reads only the first line, so the pipe is full after two minutes of play.
    /// Then the helper waits while it writes, and must still notice when the app is gone.
    #[test]
    fn a_full_pipe_still_shows_that_the_app_is_gone() {
        let name = format!("{:016x}", std::process::id());
        let pipe = name.clone();
        let helper = thread::spawn(move || {
            let mut pipe = open_pipe(&pipe).unwrap();
            pipe.write_all(b"on\n").unwrap();
            let mut written = 0;
            while pipe.write_all(b".").is_ok() {
                written += 1;
            }
            written
        });
        let (app, line) = listen(&name).unwrap();
        assert_eq!(line, "on\n");
        thread::sleep(Duration::from_millis(700));
        assert!(!helper.is_finished(), "a full pipe is no reason to stop");
        drop(app);
        let start = Instant::now();
        let written = helper.join().unwrap();
        assert!(start.elapsed() < Duration::from_secs(1));
        println!("{written} dots were written");
        assert!(written >= 200, "{written}");
    }

    #[test]
    fn only_laptops_known_to_have_the_mode() {
        for (maker, models) in [
            (
                "Dell Inc.",
                "G3 3590, G5 5505, Dell G15 5511, Dell G15 Special Edition 5521, Dell G16 7630",
            ),
            (
                "Alienware",
                "Alienware m16 R1, Alienware m18 R2, Alienware x16 R1, Alienware 16X Aurora AC16251",
            ),
        ] {
            for model in models.split(", ") {
                assert!(has_the_mode(maker, model), "{model}");
            }
        }
        for (maker, model) in [
            ("Dell Inc.", ""),
            ("Dell Inc.", "XPS 15 9510"),
            ("Dell Inc.", "G7 7700"),
            ("Dell Inc.", "G55"),
            ("Alienware", "Alienware m15 R7"),
            ("Alienware", "Alienware m16 R1 AMD"),
            ("Alienware", "Alienware m16 R2"),
            ("GIGABYTE", "G5 KC"),
            ("", "G5 5505"),
        ] {
            assert!(!has_the_mode(maker, model), "{maker} {model}");
        }
    }

    #[test]
    fn reads_the_name_of_this_pc() {
        println!("{:?}, performance mode: {}", maker_and_model(), available());
        let (maker, model) = maker_and_model().unwrap();
        assert!(!maker.contains('\0') && !model.contains('\0'));
    }

    /// Asks the real Windows, but only whether the class exists.
    #[test]
    fn looking_for_the_real_laptop_changes_nothing_and_is_repeatable() {
        assert_eq!(available(), available());
    }
}
