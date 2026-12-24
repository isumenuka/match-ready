//! A small harmless window for tests. It plays the part of the game or of an open program.
//!
//!     dummy                 closes by itself after 8 seconds
//!     dummy --seconds 60    stays open longer (or set VBT_SECONDS=60)
//!     dummy --stubborn      ignores a normal close
//!     dummy --helper        starts a copy of itself as soon as its priority is lowered
//!
//! With VBT_LOOK_AT=<file> it first writes down how that file looks.

#![windows_subsystem = "windows"]

use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::core::w;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{GetSysColorBrush, COLOR_WINDOW};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetPriorityClass, BELOW_NORMAL_PRIORITY_CLASS,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const END: usize = 1;
const LOOK: usize = 2;

static STUBBORN: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn on_message(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_CLOSE if STUBBORN.load(Ordering::Relaxed) => 0,
        WM_TIMER if w == END => {
            DestroyWindow(hwnd);
            0
        }
        WM_TIMER if w == LOOK => {
            if GetPriorityClass(GetCurrentProcess()) == BELOW_NORMAL_PRIORITY_CLASS {
                KillTimer(hwnd, LOOK);
                start_helper();
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

/// Starts a copy and writes its id next to the program, so the test can find it.
fn start_helper() {
    let exe = std::env::current_exe().unwrap();
    let helper = Command::new(&exe).args(["--seconds", "60"]).spawn();
    std::fs::write(
        exe.with_extension("helper"),
        helper.unwrap().id().to_string(),
    )
    .unwrap();
}

/// Shows a test what was already done to a file before this program started.
fn look_at_file() {
    let Some(file) = std::env::var_os("VBT_LOOK_AT") else {
        return;
    };
    let locked = std::fs::metadata(&file).unwrap().permissions().readonly();
    let text = std::fs::read_to_string(&file).unwrap();
    let note = std::env::current_exe().unwrap().with_extension("seen");
    std::fs::write(note, format!("locked: {locked}\n{text}")).unwrap();
}

fn main() {
    look_at_file();
    let args: Vec<String> = std::env::args().collect();
    let has = |flag: &str| args.iter().any(|a| a == flag);
    let seconds = args.iter().position(|a| a == "--seconds");
    let seconds = seconds.map(|i| args[i + 1].clone());
    let seconds = seconds.or_else(|| std::env::var("VBT_SECONDS").ok());
    let seconds: u32 = seconds.map_or(8, |s| s.parse().unwrap());
    STUBBORN.store(has("--stubborn"), Ordering::Relaxed);
    unsafe {
        let mut class: WNDCLASSW = std::mem::zeroed();
        class.lpfnWndProc = Some(on_message);
        class.hbrBackground = GetSysColorBrush(COLOR_WINDOW);
        class.lpszClassName = w!("MatchReadyTest");
        RegisterClassW(&class);
        let window = CreateWindowExW(
            0,
            class.lpszClassName,
            w!("Match Ready test (closes by itself)"),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
            40,
            40,
            340,
            80,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        SetTimer(window, END, seconds * 1000, None);
        if has("--helper") {
            SetTimer(window, LOOK, 200, None);
        }
        ShowWindow(window, SW_SHOWNOACTIVATE);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&msg);
        }
    }
}
