//! Your open programs: list them, ask them to close, and lower or restore their priority.
//! Only programs with a window, or that you start with Windows, are ever considered.

use crate::guard::{self, Want};
use crate::procs::{self, Proc};
use std::collections::{HashMap, HashSet};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
};
use windows_sys::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, HIGH_PRIORITY_CLASS,
    NORMAL_PRIORITY_CLASS,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindow, GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible,
    PostMessageW, GW_OWNER, WM_CLOSE,
};

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[derive(Clone, Debug)]
pub struct App {
    /// Lower-case file name. This is what the saved choices refer to.
    pub exe: String,
    pub title: String,
    pub ram_mb: u64,
    pub has_window: bool,
}

struct Window {
    hwnd: HWND,
    pid: u32,
    visible: bool,
    titled: bool,
    /// Belongs to another window, like a dialog or an invisible keyboard helper.
    owned: bool,
}

fn windows() -> Vec<Window> {
    unsafe extern "system" fn each(hwnd: HWND, out: LPARAM) -> BOOL {
        let out = &mut *(out as *mut Vec<Window>);
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        out.push(Window {
            hwnd,
            pid,
            visible: IsWindowVisible(hwnd) != 0,
            titled: GetWindowTextLengthW(hwnd) > 0,
            owned: !GetWindow(hwnd, GW_OWNER).is_null(),
        });
        1
    }
    let mut out: Vec<Window> = Vec::with_capacity(400);
    unsafe { EnumWindows(Some(each), &mut out as *mut Vec<Window> as LPARAM) };
    out
}

/// Programs of the signed-in user, leaving out everything the guard protects.
fn my_programs() -> Vec<Proc> {
    let me = std::process::id();
    let all = procs::snapshot().unwrap_or_default();
    let Some(session) = all.iter().find(|p| p.pid == me).map(|p| p.session) else {
        return Vec::new();
    };
    all.into_iter()
        .filter(|p| p.session == session && p.pid != me && !guard::is_protected(&p.name))
        .collect()
}

/// Biggest first.
pub fn list() -> Vec<App> {
    let programs = my_programs();
    let with_window: HashSet<u32> = windows()
        .iter()
        .filter(|w| w.visible && w.titled)
        .map(|w| w.pid)
        .collect();
    let at_startup = startup_programs();

    let mut groups: HashMap<&str, Vec<&Proc>> = HashMap::new();
    for p in &programs {
        groups.entry(&p.name).or_default().push(p);
    }
    let mut apps: Vec<App> = groups
        .into_iter()
        .filter_map(|(exe, members)| {
            let main = members.iter().find(|p| with_window.contains(&p.pid));
            if main.is_none() && !at_startup.contains(exe) {
                return None;
            }
            // The guard also checks the folder, so Windows' own tools drop out here.
            let one = main.unwrap_or(&members[0]);
            let path = guard::open(one.pid, exe, Want::Info)?.path.clone();
            Some(App {
                exe: exe.to_string(),
                title: friendly_name(&path).unwrap_or_else(|| exe.trim_end_matches(".exe").into()),
                ram_mb: members.iter().map(|p| p.ram_bytes).sum::<u64>() / (1024 * 1024),
                has_window: main.is_some(),
            })
        })
        .collect();
    apps.sort_by(|a, b| b.ram_mb.cmp(&a.ram_mb).then(a.exe.cmp(&b.exe)));
    apps
}

/// RAM these programs use right now, all their processes together.
pub fn ram_mb(exes: &[String]) -> u64 {
    let programs = my_programs();
    let theirs = programs.iter().filter(|p| exes.contains(&p.name));
    theirs.map(|p| p.ram_bytes).sum::<u64>() / (1024 * 1024)
}

// ---------------------------------------------------------------- closing

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Closed,
    Forced,
    StillOpen,
}

/// Asks each program to close, the same way as clicking its X. A program may still
/// ask about unsaved work. It is ended only if `force` is on and it does not close.
pub fn close(exes: &[String], force: bool, wait: Duration) -> Vec<(String, Outcome)> {
    let programs = my_programs();
    let all_windows = windows();
    let mut waiting: Vec<(String, Vec<Proc>)> = Vec::new();
    for exe in exes {
        let exe = exe.to_lowercase();
        // Only processes that own a window. Their helpers end together with them.
        let owners: Vec<Proc> = programs
            .iter()
            .filter(|p| p.name == exe && all_windows.iter().any(|w| w.pid == p.pid))
            .filter(|p| guard::open(p.pid, &exe, Want::Info).is_some())
            .cloned()
            .collect();
        if owners.is_empty() {
            continue;
        }
        let mine: Vec<&Window> = all_windows
            .iter()
            .filter(|w| w.titled && owners.iter().any(|p| p.pid == w.pid))
            .collect();
        let shown = mine.iter().any(|w| w.visible);
        for w in mine.iter().filter(|w| w.visible || !(shown || w.owned)) {
            unsafe { PostMessageW(w.hwnd, WM_CLOSE, 0, 0) };
        }
        waiting.push((exe, owners));
    }

    let mut done = Vec::new();
    let settle = |waiting: &mut Vec<(String, Vec<Proc>)>,
                  done: &mut Vec<(String, Outcome)>,
                  how: Outcome,
                  limit: Duration| {
        let start = Instant::now();
        while !waiting.is_empty() {
            if let Some(now) = procs::snapshot() {
                waiting.retain(|(exe, owners)| {
                    let alive = owners.iter().any(|o| same(&now, o.pid, o.started));
                    if !alive {
                        done.push((exe.clone(), how));
                    }
                    alive
                });
            }
            if start.elapsed() >= limit {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    settle(&mut waiting, &mut done, Outcome::Closed, wait);
    if force && !waiting.is_empty() {
        let now = procs::snapshot().unwrap_or_default();
        for (exe, owners) in &waiting {
            for o in owners.iter().filter(|o| same(&now, o.pid, o.started)) {
                if let Some(p) = guard::open(o.pid, exe, Want::End) {
                    p.end();
                }
            }
        }
        settle(
            &mut waiting,
            &mut done,
            Outcome::Forced,
            Duration::from_secs(3),
        );
    }
    done.extend(waiting.into_iter().map(|(e, _)| (e, Outcome::StillOpen)));
    done
}

fn same(now: &[Proc], pid: u32, started: i64) -> bool {
    now.iter().any(|p| p.pid == pid && p.started == started)
}

// ---------------------------------------------------------------- priority

#[derive(Clone, Debug)]
struct Changed {
    pid: u32,
    started: i64,
    old: u32,
}

/// What `lower` did, so that `restore` can undo it.
#[derive(Clone, Debug, Default)]
pub struct Lowered {
    programs: Vec<Changed>,
    /// Start time of the newest program at that moment. Anything newer came later.
    newest: i64,
}

/// Lets the game go first when the CPU is busy. Undone by `restore`.
pub fn lower(exes: &[String]) -> Lowered {
    let mut lowered = Lowered::default();
    for p in my_programs() {
        lowered.newest = lowered.newest.max(p.started);
        if !exes.contains(&p.name) {
            continue;
        }
        let Some(program) = guard::open(p.pid, &p.name, Want::Priority) else {
            continue;
        };
        let old = program.priority();
        let normal_or_higher = [
            NORMAL_PRIORITY_CLASS,
            ABOVE_NORMAL_PRIORITY_CLASS,
            HIGH_PRIORITY_CLASS,
        ]
        .contains(&old);
        if normal_or_higher && program.set_priority(BELOW_NORMAL_PRIORITY_CLASS) {
            lowered.programs.push(Changed {
                pid: p.pid,
                started: p.started,
                old,
            });
        }
    }
    lowered
}

/// Puts the priorities back and returns for how many different programs. Windows gives
/// a lowered program's new helpers the same low priority, so those are included.
pub fn restore(lowered: &Lowered) -> usize {
    let mut now = my_programs();
    now.sort_by_key(|p| p.started); // a program always comes before its helpers
    let mut family: HashMap<u32, i64> = lowered
        .programs
        .iter()
        .map(|c| (c.pid, c.started))
        .collect();
    let mut restored = HashSet::new();
    for p in &now {
        let changed = lowered
            .programs
            .iter()
            .find(|c| c.pid == p.pid && c.started == p.started);
        let old = match changed {
            Some(c) => c.old,
            None => {
                let helper = p.started > lowered.newest
                    && family.get(&p.parent).is_some_and(|s| *s <= p.started);
                if !helper {
                    continue;
                }
                family.insert(p.pid, p.started);
                NORMAL_PRIORITY_CLASS
            }
        };
        // Leave it alone if the program has chosen another priority since.
        let done = guard::open(p.pid, &p.name, Want::Priority).is_some_and(|program| {
            program.priority() == BELOW_NORMAL_PRIORITY_CLASS && program.set_priority(old)
        });
        if done {
            restored.insert(&p.name);
        }
    }
    restored.len()
}

// ---------------------------------------------------------------- names

/// File names of programs that this user starts with Windows. Read only.
fn startup_programs() -> HashSet<String> {
    let mut out = HashSet::new();
    let path = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    unsafe {
        let mut key: HKEY = null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_READ, &mut key) != 0 {
            return out;
        }
        for index in 0.. {
            let mut name = [0u16; 256];
            let mut name_len = name.len() as u32;
            let mut data = [0u16; 2048];
            let mut data_len = std::mem::size_of_val(&data) as u32;
            let status = RegEnumValueW(
                key,
                index,
                name.as_mut_ptr(),
                &mut name_len,
                null(),
                null_mut(),
                data.as_mut_ptr().cast(),
                &mut data_len,
            );
            const ERROR_MORE_DATA: u32 = 234;
            if status == ERROR_MORE_DATA {
                continue;
            }
            if status != 0 {
                break;
            }
            let text = String::from_utf16_lossy(&data[..data_len as usize / 2]);
            out.extend(program_of_command(&text));
        }
        RegCloseKey(key);
    }
    out
}

/// `"C:\Folder\App.exe" --flag` gives `app.exe`.
fn program_of_command(command: &str) -> Option<String> {
    let command = command.trim_end_matches('\0').trim().to_lowercase();
    let path = match command.strip_prefix('"') {
        Some(rest) => rest.split('"').next()?,
        None => &command[..command.find(".exe")? + 4],
    };
    let file = path.rsplit(['\\', '/']).next()?;
    file.ends_with(".exe").then(|| file.to_string())
}

/// The name Windows shows in Task Manager, such as "Google Chrome".
fn friendly_name(path: &str) -> Option<String> {
    let path = wide(path);
    unsafe {
        let mut ignored = 0;
        let size = GetFileVersionInfoSizeW(path.as_ptr(), &mut ignored);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u32; size as usize / 4 + 1];
        if GetFileVersionInfoW(path.as_ptr(), 0, size, data.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let query = |name: &str| -> Option<(*const u16, usize)> {
            let name = wide(name);
            let mut value = null_mut();
            let mut len = 0u32;
            let ok = VerQueryValueW(data.as_ptr().cast(), name.as_ptr(), &mut value, &mut len);
            (ok != 0 && !value.is_null() && len > 0)
                .then_some((value.cast_const().cast::<u16>(), len as usize))
        };
        let (language, _) = query("\\VarFileInfo\\Translation")?;
        let (a, b) = (*language, *language.add(1));
        let (text, len) = query(&format!(
            "\\StringFileInfo\\{a:04x}{b:04x}\\FileDescription"
        ))?;
        let name = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        let name = name.trim_end_matches('\0').trim();
        (!name.is_empty()).then(|| name.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_program_in_a_startup_command() {
        let f = |s| program_of_command(s);
        assert_eq!(
            f("\"C:\\Users\\A B\\Discord\\Discord.exe\" --processStart Discord.exe"),
            Some("discord.exe".into())
        );
        assert_eq!(
            f("C:\\Program Files (x86)\\Neat Download Manager\\NeatDM.exe -autostart\0"),
            Some("neatdm.exe".into())
        );
        assert_eq!(f("rundll32 something"), None);
        assert_eq!(f(""), None);
        assert_eq!(f("\""), None);
    }

    #[test]
    fn never_lists_a_protected_program() {
        for app in list() {
            assert!(!guard::is_protected(&app.exe), "{}", app.exe);
            assert!(!app.title.is_empty());
        }
    }

    #[test]
    fn ignores_protected_names_even_if_saved_as_ticked() {
        let names: Vec<String> = ["explorer.exe", "RiotClientServices.exe", "vgtray.exe"]
            .map(String::from)
            .to_vec();
        assert!(close(&names, true, Duration::ZERO).is_empty());
        let lower_case: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
        assert!(lower(&lower_case).programs.is_empty());
    }

    #[test]
    fn reads_a_friendly_name() {
        let windows = std::env::var("SystemRoot").unwrap();
        let name = friendly_name(&format!("{windows}\\explorer.exe")).unwrap();
        assert!(name.contains("Explorer"), "{name}");
        assert_eq!(friendly_name("C:\\no\\such\\file.exe"), None);
    }
}
