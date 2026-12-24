//! The safety rule, in one place.
//!
//! This is the only file that may open another process. It refuses VALORANT, the
//! Riot Client, Vanguard and Windows itself by name, before any handle exists.
//! It has no way to ask for memory access, to any program at all.

use crate::procs;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Threading::{
    GetPriorityClass, OpenProcess, QueryFullProcessImageNameW, SetPriorityClass, TerminateProcess,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION,
    PROCESS_TERMINATE,
};

/// Any program whose file name contains one of these is off limits.
const PROTECTED_WORDS: &[&str] = &["valorant", "riot", "vanguard", "league"];

/// Vanguard's own programs are vgc.exe, vgm.exe, vgtray.exe and vgk.sys.
const PROTECTED_PREFIX: &str = "vg";

const PROTECTED_NAMES: &[&str] = &[
    // Helpers that ship inside the VALORANT folder.
    "crashreportclient.exe",
    "epicwebhelper.exe",
    "unrealcefsubprocess.exe",
    // Windows and its security tools.
    "",
    "system",
    "system idle process",
    "registry",
    "memory compression",
    "secure system",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "svchost.exe",
    "fontdrvhost.exe",
    "dwm.exe",
    "explorer.exe",
    "sihost.exe",
    "taskhostw.exe",
    "ctfmon.exe",
    "conhost.exe",
    "dllhost.exe",
    "audiodg.exe",
    "runtimebroker.exe",
    "applicationframehost.exe",
    "msmpeng.exe",
    "mpdefendercoreservice.exe",
    "nissrv.exe",
    "securityhealthservice.exe",
    "securityhealthsystray.exe",
];

const PROTECTED_FOLDERS: &[&str] = &[
    "\\riot games\\",
    "\\riot vanguard\\",
    "\\windows defender\\",
];

pub fn is_protected(exe: &str) -> bool {
    let exe = exe.trim().to_lowercase();
    exe.starts_with(PROTECTED_PREFIX)
        || PROTECTED_WORDS.iter().any(|w| exe.contains(w))
        || PROTECTED_NAMES.contains(&exe.as_str())
}

pub fn is_protected_path(path: &str) -> bool {
    let path = path.to_lowercase().replace('/', "\\");
    let windows = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let windows = format!("{}\\", windows.to_lowercase().trim_end_matches('\\'));
    let file = path.rsplit('\\').next().unwrap_or("");
    path.starts_with(&windows)
        || PROTECTED_FOLDERS.iter().any(|f| path.contains(f))
        || is_protected(file)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Want {
    /// File path only.
    Info,
    /// Read and change the priority.
    Priority,
    /// End the program. Used only when the user ticked "force close".
    End,
}

/// A checked handle to an ordinary program.
pub struct Program {
    handle: HANDLE,
    pub path: String,
}

impl Drop for Program {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.handle) };
    }
}

/// Opens process `pid`, but only if it is still the ordinary program `exe`.
pub fn open(pid: u32, exe: &str, want: Want) -> Option<Program> {
    let exe = exe.to_lowercase();
    if is_protected(&exe) || pid == std::process::id() {
        return None;
    }
    // Windows reuses ids. Look again right now, without a handle, so an old id can
    // never lead to a different program such as the game.
    let now = procs::snapshot()?;
    if !now.iter().any(|p| p.pid == pid && p.name == exe) {
        return None;
    }
    let info = open_raw(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let file = info.path.to_lowercase();
    if is_protected_path(&info.path) || !file.ends_with(&format!("\\{exe}")) {
        return None;
    }
    // While `info` is open, Windows cannot give this id to another process.
    match want {
        Want::Info => Some(info),
        Want::Priority => open_raw(
            pid,
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION,
        ),
        Want::End => open_raw(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE),
    }
}

fn open_raw(pid: u32, rights: u32) -> Option<Program> {
    unsafe {
        let handle = OpenProcess(rights, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut program = Program {
            handle,
            path: String::new(),
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        if QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) == 0 {
            return None;
        }
        program.path = String::from_utf16_lossy(&buf[..len as usize]);
        Some(program)
    }
}

impl Program {
    pub fn priority(&self) -> u32 {
        unsafe { GetPriorityClass(self.handle) }
    }

    pub fn set_priority(&self, class: u32) -> bool {
        unsafe { SetPriorityClass(self.handle, class) != 0 }
    }

    pub fn end(&self) -> bool {
        unsafe { TerminateProcess(self.handle, 1) != 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_riot_vanguard_and_windows() {
        for name in [
            "VALORANT.exe",
            "VALORANT-Win64-Shipping.exe",
            "RiotClientServices.exe",
            "Riot Client.exe",
            "RiotClientCrashHandler.exe",
            "vgc.exe",
            "vgm.exe",
            "vgtray.exe",
            "CrashReportClient.exe",
            "EpicWebHelper.exe",
            "LeagueClient.exe",
            "explorer.exe",
            "svchost.exe",
            "lsass.exe",
            "MsMpEng.exe",
            "System",
            "",
        ] {
            assert!(is_protected(name), "{name} must be protected");
            assert!(open(4, name, Want::Info).is_none());
            assert!(open(4, name, Want::Priority).is_none());
            assert!(open(4, name, Want::End).is_none());
        }
    }

    #[test]
    fn refuses_protected_folders_whatever_the_file_is_called() {
        for path in [
            "C:\\Riot Games\\VALORANT\\live\\Something New.exe",
            "D:/Games/Riot Games/Riot Client/helper.exe",
            "C:\\Program Files\\Riot Vanguard\\new-name.exe",
            "C:\\Windows\\System32\\notepad.exe",
            "c:\\windows\\explorer.exe",
            "C:\\ProgramData\\Microsoft\\Windows Defender\\Platform\\x\\tool.exe",
        ] {
            assert!(is_protected_path(path), "{path} must be protected");
        }
    }

    #[test]
    fn allows_ordinary_programs() {
        for name in ["chrome.exe", "Code.exe", "Discord.exe", "handy.exe"] {
            assert!(!is_protected(name));
        }
        assert!(!is_protected_path(
            "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"
        ));
        assert!(!is_protected_path("C:\\WindowsApps\\thing.exe"));
    }

    /// Every protected program that is running right now must be refused.
    #[test]
    fn refuses_everything_protected_on_this_pc() {
        let all = procs::snapshot().unwrap();
        let mut seen = 0;
        for p in all.iter().filter(|p| is_protected(&p.name)) {
            assert!(open(p.pid, &p.name, Want::Info).is_none(), "{}", p.name);
            seen += 1;
        }
        assert!(seen > 10);
    }

    #[test]
    fn refuses_a_wrong_or_reused_id() {
        let all = procs::snapshot().unwrap();
        let other = all.iter().find(|p| !is_protected(&p.name)).unwrap();
        assert!(open(other.pid, "some-other-name.exe", Want::Info).is_none());
        assert!(open(std::process::id(), "match-ready.exe", Want::Info).is_none());
    }

    /// No other source file may contain a call that opens or reads a process.
    #[test]
    fn only_this_file_opens_processes() {
        let forbidden = [
            concat!("Open", "Process("),
            concat!("ReadProcess", "Memory"),
            concat!("WriteProcess", "Memory"),
            concat!("VirtualAlloc", "Ex"),
            concat!("CreateRemote", "Thread"),
            concat!("SetWindows", "HookEx"),
            concat!("Send", "Input("),
            concat!("PROCESS_VM_", "READ"),
            concat!("PROCESS_ALL_", "ACCESS"),
        ];
        for (file, text) in sources() {
            for word in forbidden {
                let allowed = file == "guard.rs" && word.starts_with("Open");
                assert!(allowed || !text.contains(word), "{word} in {file}");
            }
        }
    }

    /// Only one file may know the game's settings file, or lock and unlock files.
    #[test]
    fn only_gamefile_changes_game_settings() {
        let words = [
            concat!("GameUser", "Settings"),
            concat!("Scalability", "Groups"),
            concat!("set_", "readonly"),
            concat!("set_", "permissions"),
        ];
        for (file, text) in sources() {
            for word in words {
                assert_eq!(
                    text.contains(word),
                    file == "gamefile.rs",
                    "{word} in {file}"
                );
            }
        }
    }

    /// Only one file may ask for administrator rights or talk to the laptop's firmware.
    #[test]
    fn only_cooling_uses_administrator_rights() {
        let words = [
            concat!("run", "as"),
            concat!("AWCC", "WmiMethod"),
            concat!("IWbem", "Services"),
            concat!("CreateNamed", "PipeW"),
        ];
        for (file, text) in sources() {
            for word in words {
                assert_eq!(
                    text.contains(word),
                    file == "cooling.rs",
                    "{word} in {file}"
                );
            }
        }
    }

    /// Name and text of every source file.
    fn sources() -> Vec<(String, String)> {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let files: Vec<_> = std::fs::read_dir(src)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let text = std::fs::read_to_string(entry.path()).unwrap();
                (entry.file_name().to_string_lossy().into_owned(), text)
            })
            .collect();
        assert!(files.len() >= 5);
        files
    }
}
