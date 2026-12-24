//! The window. It uses plain Windows controls, so it needs very little RAM while you play.

use crate::apps::{self, wide, App};
use crate::checks::{self, Line};
use crate::config::{self, Config};
use crate::gamefile;
use crate::launch::{self, Done, Event, Job};
use crate::report::{self, Record};
use std::cell::{Cell, RefCell};
use std::mem::{size_of, zeroed};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use windows_sys::core::w;
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    CreateFontIndirectW, DeleteObject, GetSysColorBrush, InvalidateRect, SetBkMode, SetTextColor,
    COLOR_WINDOW, FW_SEMIBOLD, HDC, HFONT, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Controls::{
    InitCommonControlsEx, SetWindowTheme, BST_CHECKED, BST_UNCHECKED, ICC_LISTVIEW_CLASSES,
    ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX, LVCFMT_LEFT, LVCFMT_RIGHT, LVCF_FMT, LVCF_TEXT,
    LVCF_WIDTH, LVCOLUMNW, LVIF_TEXT, LVIS_STATEIMAGEMASK, LVITEMW, LVM_DELETEALLITEMS,
    LVM_GETITEMSTATE, LVM_INSERTCOLUMNW, LVM_INSERTITEMW, LVM_SETCOLUMNWIDTH,
    LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETITEMSTATE, LVM_SETITEMTEXTW, LVS_EX_CHECKBOXES,
    LVS_EX_DOUBLEBUFFER, LVS_EX_FULLROWSELECT, LVS_NOSORTHEADER, LVS_REPORT, LVS_SINGLESEL,
    WC_LISTVIEWW,
};
use windows_sys::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi,
    SystemParametersInfoForDpi,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS: windows_sys::core::PCWSTR = w!("MatchReadyWindow");
const STYLE: WINDOW_STYLE = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
/// Size of the inside of the window at 100% scaling.
const SIZE: (i32, i32) = (860, 572);

/// Shows "&" in a label as it is.
const SS_NOPREFIX: u32 = 0x80;

const ID_GO: usize = 1; // also what the Enter key presses
const ID_REFRESH: usize = 11;
const ID_LOW: usize = 12;
const ID_ABOUT: usize = 13;

const RIOT_NOTICE: &str = "Match Ready isn't endorsed by Riot Games and doesn't reflect the views or \
opinions of Riot Games or anyone officially involved in producing or managing Riot Games properties. \
Riot Games, and all associated properties are trademarks or registered trademarks of Riot Games, Inc.";
const LOW_WARNING: &str = "This changes six quality lines in VALORANT's own settings file and locks \
the file, so the game cannot change them back.\n\n\
Riot has no rule that clearly allows this. Its terms forbid changing its services, so there is a \
risk for your account, up to a ban. The gain may also be small.\n\n\
The safe way is to choose low graphics in VALORANT's own video settings.\n\n\
While the file is locked, VALORANT cannot save changes to resolution, fullscreen or VSync. Untick the \
box to get your old graphics back.\n\n\
Do you want to switch it on anyway?";

const MSG_STATUS: u32 = WM_APP + 1;
const MSG_CHECKS: u32 = WM_APP + 2;
const MSG_APPS: u32 = WM_APP + 3;
const MSG_HISTORY: u32 = WM_APP + 4;
const MSG_PLAYING: u32 = WM_APP + 5;
const MSG_DONE: u32 = WM_APP + 6;

const GREEN: u32 = rgb(0x1B, 0x7F, 0x3B);
const AMBER: u32 = rgb(0xA3, 0x4A, 0x00);

const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | g << 8 | b << 16
}

/// Lets a worker thread hand a value to the window.
#[derive(Clone, Copy)]
struct Post(isize);

impl Post {
    fn send<T: Send>(self, msg: u32, value: T) {
        let raw = Box::into_raw(Box::new(value));
        unsafe {
            if PostMessageW(self.0 as HWND, msg, 0, raw as LPARAM) == 0 {
                drop(Box::from_raw(raw)); // the window is gone
            }
        }
    }
}

/// Takes back a value sent with `Post::send`. `T` must be the type that was sent.
unsafe fn take<T>(value: LPARAM) -> T {
    *Box::from_raw(value as *mut T)
}

struct Fonts {
    normal: HFONT,
    bold: HFONT,
    big: HFONT,
}

impl Fonts {
    fn new(dpi: u32) -> Fonts {
        unsafe {
            let mut m: NONCLIENTMETRICSW = zeroed();
            m.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
            SystemParametersInfoForDpi(
                SPI_GETNONCLIENTMETRICS,
                m.cbSize,
                (&mut m as *mut NONCLIENTMETRICSW).cast(),
                0,
                dpi,
            );
            let normal = CreateFontIndirectW(&m.lfMessageFont);
            m.lfMessageFont.lfWeight = FW_SEMIBOLD as i32;
            let bold = CreateFontIndirectW(&m.lfMessageFont);
            m.lfMessageFont.lfHeight = m.lfMessageFont.lfHeight * 13 / 10;
            let big = CreateFontIndirectW(&m.lfMessageFont);
            Fonts { normal, bold, big }
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for font in [self.normal, self.bold, self.big] {
            unsafe { DeleteObject(font) };
        }
    }
}

struct Ui {
    window: HWND,
    checks_title: HWND,
    about: HWND,
    notice: HWND,
    checks: [HWND; 5],
    list_title: HWND,
    list: HWND,
    force: HWND,
    low: HWND,
    report_title: HWND,
    report: HWND,
    notes: HWND,
    go: HWND,
    refresh: HWND,
    status: HWND,
    fonts: RefCell<Fonts>,
    lines: RefCell<Vec<Line>>,
    apps: RefCell<Vec<App>>,
    config: RefCell<Config>,
    /// Set in a test: what to start instead of VALORANT.
    practice: Option<Job>,
    stop: Arc<AtomicBool>,
    running: Cell<bool>,
    closing: Cell<bool>,
}

/// Opens the window and returns when it is closed.
pub fn run(practice: Option<Job>) -> Result<(), String> {
    unsafe {
        CreateMutexW(null(), 0, w!("Local\\MatchReady"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let other = FindWindowW(CLASS, null());
            ShowWindow(other, SW_RESTORE);
            SetForegroundWindow(other);
            return Ok(());
        }
        InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES | ICC_STANDARD_CLASSES,
        });
        let module = GetModuleHandleW(null());
        let mut class: WNDCLASSEXW = zeroed();
        class.cbSize = size_of::<WNDCLASSEXW>() as u32;
        class.lpfnWndProc = Some(on_message);
        class.hInstance = module;
        class.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        class.hIcon = icon(GetSystemMetricsForDpi(SM_CXICON, GetDpiForSystem()));
        class.hIconSm = icon(GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()));
        class.hbrBackground = GetSysColorBrush(COLOR_WINDOW);
        class.lpszClassName = CLASS;
        RegisterClassExW(&class);

        let (width, height) = outer_size(GetDpiForSystem());
        let window = CreateWindowExW(
            0,
            CLASS,
            w!("Match Ready"),
            STYLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            width,
            height,
            null_mut(),
            null_mut(),
            module,
            null(),
        );
        if window.is_null() {
            return Err("Windows could not open the window.".into());
        }
        let ui: &'static Ui = Box::leak(Box::new(Ui::new(window, practice)));
        SetWindowLongPtrW(window, GWLP_USERDATA, ui as *const Ui as isize);
        ui.apply_scale();
        ui.show_history(&report::load_history());
        ShowWindow(window, SW_SHOWNORMAL);
        ui.reload();

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(window, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    Ok(())
}

/// The app's icon, made from the smallest picture that is big enough.
fn icon(size: i32) -> HICON {
    const FILE: &[u8] = include_bytes!("../assets/match-ready.ico");
    let number = |at: usize| u32::from_le_bytes(FILE[at..at + 4].try_into().unwrap()) as usize;
    // After 6 bytes comes a list of 16-byte entries: width, ..., length, position.
    let entries = FILE[6..].chunks(16).take(FILE[4] as usize).enumerate();
    let (i, _) = entries
        .filter(|(_, e)| e[0] == 0 || e[0] as i32 >= size) // 0 stands for 256
        .min_by_key(|(_, e)| e[0].wrapping_sub(1))
        .expect("the icon file has a 256 pixel picture");
    let (length, at) = (number(6 + 16 * i + 8), number(6 + 16 * i + 12));
    let picture = &FILE[at..at + length];
    let version = 0x0003_0000;
    unsafe { CreateIconFromResourceEx(picture.as_ptr(), length as u32, 1, version, size, size, 0) }
}

/// For a problem before there is a window to show it in.
pub fn complain(why: &str) {
    let kind = MB_OK | MB_ICONERROR;
    unsafe { MessageBoxW(null_mut(), wide(why).as_ptr(), w!("Match Ready"), kind) };
}

fn outer_size(dpi: u32) -> (i32, i32) {
    let scale = |v: i32| v * dpi as i32 / 96;
    let mut r = RECT {
        left: 0,
        top: 0,
        right: scale(SIZE.0),
        bottom: scale(SIZE.1),
    };
    unsafe { AdjustWindowRectExForDpi(&mut r, STYLE, 0, 0, dpi) };
    (r.right - r.left, r.bottom - r.top)
}

unsafe extern "system" fn on_message(
    window: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ui = (GetWindowLongPtrW(window, GWLP_USERDATA) as *const Ui).as_ref();
    let Some(ui) = ui else {
        return DefWindowProcW(window, msg, wparam, lparam);
    };
    match msg {
        WM_COMMAND if wparam == ID_GO => ui.go(),
        WM_COMMAND if wparam == ID_REFRESH => ui.reload(),
        WM_COMMAND if wparam == ID_LOW => ui.graphics_clicked(),
        WM_COMMAND if wparam == ID_ABOUT => ui.about(),
        WM_CTLCOLORSTATIC => return ui.text_color(wparam as HDC, lparam as HWND),
        WM_DPICHANGED => {
            let r = &*(lparam as *const RECT);
            SetWindowPos(
                window,
                null_mut(),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            ui.apply_scale();
        }
        MSG_STATUS => set_text(ui.status, &take::<String>(lparam)),
        MSG_CHECKS => ui.show_checks(take(lparam)),
        MSG_APPS => ui.show_apps(take(lparam)),
        MSG_HISTORY => ui.show_history(&take::<Vec<Record>>(lparam)),
        MSG_PLAYING => {
            take::<()>(lparam);
            ShowWindow(window, SW_MINIMIZE);
        }
        MSG_DONE => ui.finished(take(lparam)),
        WM_CLOSE => ui.close(),
        WM_DESTROY => PostQuitMessage(0),
        _ => return DefWindowProcW(window, msg, wparam, lparam),
    }
    0
}

fn set_text(control: HWND, text: &str) {
    unsafe { SetWindowTextW(control, wide(text).as_ptr()) };
}

fn enable(control: HWND, on: bool) {
    unsafe { EnableWindow(control, on as i32) };
}

fn set_checked(tick_box: HWND, on: bool) {
    let state = if on { BST_CHECKED } else { BST_UNCHECKED };
    unsafe { SendMessageW(tick_box, BM_SETCHECK, state as WPARAM, 0) };
}

fn is_checked(tick_box: HWND) -> bool {
    unsafe { SendMessageW(tick_box, BM_GETCHECK, 0, 0) == BST_CHECKED as LRESULT }
}

impl Ui {
    fn new(window: HWND, practice: Option<Job>) -> Ui {
        let control = |class, text: &str, style: u32, edge: u32, id: usize| unsafe {
            CreateWindowExW(
                edge,
                class,
                wide(text).as_ptr(),
                WS_CHILD | WS_VISIBLE | style,
                0,
                0,
                0,
                0,
                window,
                id as HMENU,
                GetModuleHandleW(null()),
                null(),
            )
        };
        let label = |text: &str| control(w!("STATIC"), text, SS_NOPREFIX, 0, 0);
        let button = |text: &str, kind: i32, id| {
            control(w!("BUTTON"), text, WS_TABSTOP | kind as u32, 0, id)
        };
        let table = || {
            let style = LVS_REPORT | LVS_SINGLESEL | LVS_NOSORTHEADER | WS_TABSTOP;
            control(WC_LISTVIEWW, "", style, WS_EX_CLIENTEDGE, 0)
        };
        let config = config::load();
        let ui = Ui {
            window,
            checks_title: label("PC check"),
            about: button("About", BS_PUSHBUTTON, ID_ABOUT),
            notice: label(RIOT_NOTICE),
            checks: std::array::from_fn(|_| label("")),
            list_title: label("Close these before the game"),
            list: table(),
            force: button(
                "Force close if a ticked program refuses (unsaved work is lost)",
                BS_AUTOCHECKBOX,
                10,
            ),
            low: button(
                "Low graphics in VALORANT (locks its settings file)",
                BS_AUTOCHECKBOX,
                ID_LOW,
            ),
            report_title: label("Did it help?"),
            report: table(),
            notes: label(""),
            go: button("Boost && Play", BS_DEFPUSHBUTTON, ID_GO),
            refresh: button("Check again", BS_PUSHBUTTON, ID_REFRESH),
            status: label("Tick the programs you do not need, then press Boost & Play."),
            fonts: RefCell::new(Fonts::new(96)),
            lines: RefCell::default(),
            apps: RefCell::default(),
            stop: Arc::default(),
            running: Cell::new(false),
            closing: Cell::new(false),
            config: RefCell::new(config),
            practice,
        };
        unsafe {
            let looks = LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER;
            for (list, extra) in [(ui.list, LVS_EX_CHECKBOXES), (ui.report, 0)] {
                SendMessageW(
                    list,
                    LVM_SETEXTENDEDLISTVIEWSTYLE,
                    0,
                    (looks | extra) as LPARAM,
                );
                SetWindowTheme(list, w!("Explorer"), null());
            }
            add_columns(ui.list, &["Program", "RAM"]);
            add_columns(ui.report, &["", "Last game", "With app", "Without"]);
        }
        set_checked(ui.force, ui.config.borrow().force_close);
        set_checked(ui.low, ui.config.borrow().low_graphics);
        enable(ui.low, ui.may_change_graphics());
        ui
    }

    /// Places everything for the current screen scaling.
    fn apply_scale(&self) {
        let dpi = unsafe { GetDpiForWindow(self.window) };
        let s = |v: i32| v * dpi as i32 / 96;
        let fonts = Fonts::new(dpi);
        let put = |control: HWND, font: HFONT, x: i32, y: i32, w: i32, h: i32| unsafe {
            SendMessageW(control, WM_SETFONT, font as WPARAM, 1);
            MoveWindow(control, s(x), s(y), s(w), s(h), 1);
        };
        let (left, right, half, full) = (16, 438, 406, 828);
        put(self.checks_title, fonts.bold, left, 12, half, 20);
        put(self.about, fonts.normal, 768, 6, 76, 26);
        put(self.notice, fonts.normal, left, 528, full, 36);
        for (i, line) in self.checks.iter().enumerate() {
            put(*line, fonts.normal, left, 34 + 20 * i as i32, full, 19);
        }
        put(self.list_title, fonts.bold, left, 146, half, 20);
        put(self.list, fonts.normal, left, 168, half, 216);
        put(self.force, fonts.normal, left, 390, half, 22);
        put(self.report_title, fonts.bold, right, 146, half, 20);
        put(self.low, fonts.normal, left, 414, half, 22);
        put(self.report, fonts.normal, right, 168, half, 162);
        put(self.notes, fonts.normal, right, 336, half, 100);
        put(self.go, fonts.big, left, 454, 220, 58);
        put(self.refresh, fonts.normal, 246, 454, 110, 58);
        put(self.status, fonts.normal, 372, 454, 472, 62);
        let columns = |list: HWND, widths: &[i32]| {
            for (i, width) in widths.iter().enumerate() {
                unsafe { SendMessageW(list, LVM_SETCOLUMNWIDTH, i, s(*width) as LPARAM) };
            }
        };
        columns(self.list, &[298, 84]);
        columns(self.report, &[156, 82, 82, 80]);
        self.fonts.replace(fonts);
        unsafe { InvalidateRect(self.window, null(), 1) };
    }

    fn text_color(&self, dc: HDC, control: HWND) -> LRESULT {
        unsafe {
            SetBkMode(dc, TRANSPARENT as i32);
            if let Some(i) = self.checks.iter().position(|c| *c == control) {
                if let Some(line) = self.lines.borrow().get(i) {
                    SetTextColor(dc, if line.ok { GREEN } else { AMBER });
                }
            }
            GetSysColorBrush(COLOR_WINDOW) as LRESULT
        }
    }

    /// Reads the PC again in the background, so the window never freezes.
    fn reload(&self) {
        if self.running.get() {
            return;
        }
        self.remember_choices();
        enable(self.refresh, false);
        let post = Post(self.window as isize);
        let long = self.config.borrow().long_uptime_hours;
        thread::spawn(move || {
            let history = report::update_history(None).unwrap_or_else(|_| report::load_history());
            let lines = checks::run(long, &history);
            post.send(MSG_HISTORY, history);
            post.send(MSG_CHECKS, lines);
        });
        thread::spawn(move || post.send(MSG_APPS, apps::list()));
    }

    fn show_checks(&self, lines: Vec<Line>) {
        self.lines.replace(lines);
        for (control, line) in self.checks.iter().zip(self.lines.borrow().iter()) {
            let mark = if line.ok { '\u{2713}' } else { '!' };
            set_text(*control, &format!("{mark}  {}", line.text));
        }
        enable(self.refresh, !self.running.get());
    }

    fn show_apps(&self, apps: Vec<App>) {
        unsafe { SendMessageW(self.list, LVM_DELETEALLITEMS, 0, 0) };
        for (row, app) in apps.iter().enumerate() {
            let title = match app.has_window {
                true => app.title.clone(),
                false => format!("{} (background)", app.title),
            };
            add_row(self.list, row, &[&title, &format!("{} MB", app.ram_mb)]);
            if self.config.borrow().close.contains(&app.exe) {
                set_ticked(self.list, row);
            }
        }
        self.apps.replace(apps);
    }

    fn show_history(&self, history: &[Record]) {
        let view = report::view(history);
        unsafe { SendMessageW(self.report, LVM_DELETEALLITEMS, 0, 0) };
        for (row, texts) in view.rows.iter().enumerate() {
            add_row(self.report, row, &texts.each_ref().map(String::as_str));
        }
        set_text(self.notes, &view.notes);
    }

    /// Copies the ticks into the saved choices. Programs that are not open right
    /// now keep the choice they had.
    fn remember_choices(&self) {
        let mut config = self.config.borrow_mut();
        let before = config.clone();
        for (row, app) in self.apps.borrow().iter().enumerate() {
            config.close.retain(|exe| *exe != app.exe);
            if is_ticked(self.list, row) {
                config.close.push(app.exe.clone());
            }
        }
        config.force_close = is_checked(self.force);
        config.low_graphics = is_checked(self.low);
        config.close.sort();
        if *config != before {
            if let Err(why) = config::save(&config) {
                set_text(self.status, &why);
            }
        }
    }

    /// A practice run leaves VALORANT's file alone, unless it was told to use it.
    fn may_change_graphics(&self) -> bool {
        self.practice.as_ref().is_none_or(|job| job.low_graphics)
    }

    /// Ticked: the file is changed at the next start of the game, and at every start
    /// after that. Not ticked: the old values come back right away.
    fn graphics_clicked(&self) {
        let agreed = || self.ask(LOW_WARNING, MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES;
        let text = if is_checked(self.low) && !agreed() {
            set_checked(self.low, false);
            "Low graphics stays off.".into()
        } else if is_checked(self.low) {
            "Boost & Play will set the graphics to low and lock the settings file.".into()
        } else {
            match gamefile::undo() {
                Ok(0) => "Boost & Play will leave your graphics settings alone.".into(),
                Ok(_) => "Your old graphics are back, and VALORANT can save its settings.".into(),
                Err(why) => {
                    set_checked(self.low, true);
                    format!("Not changed. {why}")
                }
            }
        };
        set_text(self.status, &text);
        self.remember_choices();
    }

    fn about(&self) {
        let text = format!(
            "Match Ready {}\nFree and open source (MIT licence)\n{}\n\n{RIOT_NOTICE}",
            env!("CARGO_PKG_VERSION"),
            env!("CARGO_PKG_REPOSITORY"),
        );
        self.ask(&text, MB_OK);
    }

    /// Shows a message in front of the window and returns the button that was pressed.
    fn ask(&self, text: &str, kind: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
        unsafe { MessageBoxW(self.window, wide(text).as_ptr(), w!("Match Ready"), kind) }
    }

    fn go(&self) {
        if self.running.get() {
            self.stop.store(true, Ordering::Relaxed);
            set_text(self.status, "Putting everything back...");
            enable(self.go, false);
            return;
        }
        self.remember_choices();
        let config = self.config.borrow().clone();
        let (shown, practice) = (self.apps.borrow().clone(), self.practice.clone());
        self.stop.store(false, Ordering::Relaxed);
        self.set_running(true);
        let (post, stop) = (Post(self.window as isize), self.stop.clone());
        let play = move || -> Result<Done, String> {
            let open = apps::list();
            // Pressed before the list was on screen? Then the remembered ticks count.
            let shown = if shown.is_empty() { &open } else { &shown };
            let mut job = launch::plan(&config, shown, &open, checks::uptime_hours());
            if let Some(practice) = practice {
                job.stand_in = practice.stand_in;
                job.low_graphics &= practice.low_graphics;
            }
            let mut done = launch::run(&job, &stop, &|event| match event {
                Event::Status(text) => post.send(MSG_STATUS, text),
                Event::GameStarted => post.send(MSG_PLAYING, ()),
            })?;
            if done.measured.is_some() && job.stand_in.is_none() {
                match launch::save_session(&done) {
                    Ok(history) => post.send(MSG_HISTORY, history),
                    Err(why) => done.message += &format!(" No report: {why}"),
                }
            }
            Ok(done)
        };
        thread::spawn(move || {
            // Even if the app has a bug here, `run` puts everything back on its way out.
            let result = catch_unwind(AssertUnwindSafe(play))
                .unwrap_or_else(|_| Err("Something went wrong. Everything was put back.".into()));
            post.send(MSG_DONE, result);
        });
    }

    fn set_running(&self, on: bool) {
        self.running.set(on);
        set_text(self.go, if on { "Stop" } else { "Boost && Play" });
        enable(self.go, true);
        for control in [self.list, self.force, self.refresh] {
            enable(control, !on);
        }
        enable(self.low, !on && self.may_change_graphics());
    }

    fn finished(&self, result: Result<Done, String>) {
        self.set_running(false);
        let text = match result {
            Ok(done) => done.message,
            Err(why) => why,
        };
        set_text(self.status, &text);
        unsafe {
            if self.closing.get() {
                DestroyWindow(self.window);
                return;
            }
            if IsIconic(self.window) != 0 {
                ShowWindow(self.window, SW_RESTORE);
            }
        }
        // Show what is open now. The ticks were saved when the game was started.
        let post = Post(self.window as isize);
        self.apps.replace(Vec::new());
        thread::spawn(move || post.send(MSG_APPS, apps::list()));
    }

    fn close(&self) {
        if self.running.get() {
            // Undo everything first. `finished` then closes the window.
            self.closing.set(true);
            self.stop.store(true, Ordering::Relaxed);
            set_text(self.status, "Putting everything back...");
            return;
        }
        self.remember_choices();
        unsafe { DestroyWindow(self.window) };
    }
}

// ---------------------------------------------------------------- list helpers

fn add_columns(list: HWND, titles: &[&str]) {
    for (i, title) in titles.iter().enumerate() {
        let mut text = wide(title);
        unsafe {
            let mut c: LVCOLUMNW = zeroed();
            c.mask = LVCF_TEXT | LVCF_WIDTH | LVCF_FMT;
            c.fmt = if i == 0 { LVCFMT_LEFT } else { LVCFMT_RIGHT };
            c.cx = 80;
            c.pszText = text.as_mut_ptr();
            SendMessageW(list, LVM_INSERTCOLUMNW, i, &c as *const LVCOLUMNW as LPARAM);
        }
    }
}

fn add_row(list: HWND, row: usize, texts: &[&str]) {
    for (column, text) in texts.iter().enumerate() {
        let mut text = wide(text);
        unsafe {
            let mut item: LVITEMW = zeroed();
            item.mask = LVIF_TEXT;
            item.iItem = row as i32;
            item.iSubItem = column as i32;
            item.pszText = text.as_mut_ptr();
            let (msg, wparam) = match column {
                0 => (LVM_INSERTITEMW, 0),
                _ => (LVM_SETITEMTEXTW, row),
            };
            SendMessageW(list, msg, wparam, &item as *const LVITEMW as LPARAM);
        }
    }
}

/// The list keeps its ticks as "state image" 1 (empty) or 2 (ticked).
fn set_ticked(list: HWND, row: usize) {
    unsafe {
        let mut item: LVITEMW = zeroed();
        item.state = 2 << 12;
        item.stateMask = LVIS_STATEIMAGEMASK;
        SendMessageW(
            list,
            LVM_SETITEMSTATE,
            row,
            &item as *const LVITEMW as LPARAM,
        );
    }
}

fn is_ticked(list: HWND, row: usize) -> bool {
    let state = unsafe { SendMessageW(list, LVM_GETITEMSTATE, row, LVIS_STATEIMAGEMASK as LPARAM) };
    state >> 12 == 2
}
