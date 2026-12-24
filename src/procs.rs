//! The list of running programs, read with the same system call Task Manager uses.
//! It needs no handle to any process, so the game can be noticed without being touched.

use std::{ffi::c_void, mem::size_of, slice};
use windows_sys::Wdk::System::SystemInformation::{
    NtQuerySystemInformation, SystemProcessInformation,
};
use windows_sys::Win32::Foundation::{STATUS_INFO_LENGTH_MISMATCH, UNICODE_STRING};

#[derive(Clone, Debug)]
pub struct Proc {
    pub pid: u32,
    /// Id of the program that started this one. That program may be gone by now.
    pub parent: u32,
    /// Lower-case file name, for example `chrome.exe`.
    pub name: String,
    pub session: u32,
    /// Start time. Windows reuses process ids, so pid + start time is the real identity.
    pub started: i64,
    pub cpu_100ns: i64,
    pub ram_bytes: u64,
}

/// Start of SYSTEM_PROCESS_INFORMATION. Microsoft's header hides some of these
/// fields as "reserved", but the layout has been the same since Windows Vista.
#[repr(C)]
struct Entry {
    next: u32,
    threads: u32,
    private_working_set: i64,
    hard_faults: u32,
    threads_peak: u32,
    cycles: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    image_name: UNICODE_STRING,
    base_priority: i32,
    pid: *mut c_void,
    parent: *mut c_void,
    handles: u32,
    session: u32,
}

/// `None` means Windows did not answer. Callers must not read that as "not running".
pub fn snapshot() -> Option<Vec<Proc>> {
    let mut size: u32 = 1024 * 1024;
    for _ in 0..8 {
        // u64 elements keep the buffer aligned for `Entry`.
        let mut buf = vec![0u64; size as usize / 8];
        let mut needed = 0u32;
        let status = unsafe {
            NtQuerySystemInformation(
                SystemProcessInformation,
                buf.as_mut_ptr().cast(),
                size,
                &mut needed,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH {
            size = (needed.max(size) + 256 * 1024).next_multiple_of(8);
            continue;
        }
        if status < 0 {
            return None;
        }
        return Some(unsafe { parse(&buf) });
    }
    None
}

unsafe fn parse(buf: &[u64]) -> Vec<Proc> {
    let base = buf.as_ptr().cast::<u8>();
    let len = std::mem::size_of_val(buf);
    let mut out = Vec::with_capacity(400);
    let mut at = 0usize;
    while at + size_of::<Entry>() <= len {
        let e = &*base.add(at).cast::<Entry>();
        let name = if e.image_name.Buffer.is_null() {
            String::new()
        } else {
            let chars =
                slice::from_raw_parts(e.image_name.Buffer, e.image_name.Length as usize / 2);
            String::from_utf16_lossy(chars).to_lowercase()
        };
        out.push(Proc {
            pid: e.pid as usize as u32,
            parent: e.parent as usize as u32,
            name,
            session: e.session,
            started: e.create_time,
            cpu_100ns: e.user_time + e.kernel_time,
            ram_bytes: e.private_working_set.max(0) as u64,
        });
        if e.next == 0 {
            break;
        }
        at += e.next as usize;
    }
    out
}

/// Is a program with this file name running? `None` when Windows did not answer.
pub fn is_running(exe: &str) -> Option<bool> {
    let exe = exe.to_lowercase();
    snapshot().map(|all| all.iter().any(|p| p.name == exe))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sees_itself_with_sane_numbers() {
        let me = std::process::id();
        let exe = std::env::current_exe().unwrap();
        let exe = exe.file_name().unwrap().to_string_lossy().to_lowercase();
        let all = snapshot().unwrap();
        let p = all.iter().find(|p| p.pid == me).expect("own process");
        assert_eq!(p.name, exe);
        assert!(p.started > 0);
        // A test program uses more than 100 KB and less than 2 GB.
        assert!(p.ram_bytes > 100_000 && p.ram_bytes < 2_000_000_000);
        assert!(all.len() > 20);
        assert_eq!(is_running(&exe.to_uppercase()), Some(true));
        assert_eq!(is_running("no-such-program.exe"), Some(false));
    }

    #[test]
    fn cpu_time_grows_while_working() {
        let me = std::process::id();
        let cpu = || {
            let all = snapshot().unwrap();
            all.iter().find(|p| p.pid == me).unwrap().cpu_100ns
        };
        let before = cpu();
        let t = std::time::Instant::now();
        let mut x = 1u64;
        while t.elapsed().as_millis() < 200 {
            x = std::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(1));
        }
        let used_ms = (cpu() - before) / 10_000;
        assert!((50..5_000).contains(&used_ms), "used {used_ms} ms");
    }
}
