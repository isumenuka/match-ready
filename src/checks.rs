//! Quick look at the PC before the game. Only reads, never changes anything.

use crate::monitor::{is_bad, router, Pinger, INTERNET};
use crate::report::{self, Record};
use crate::wifi::Wifi;
use std::thread;
use std::time::Duration;
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::SystemInformation::{
    GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};

/// Less free RAM than this and Windows starts moving programs to the disk.
const LOW_RAM_MB: u64 = 2500;

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub ok: bool,
    pub text: String,
}

fn good(text: impl Into<String>) -> Line {
    Line {
        ok: true,
        text: text.into(),
    }
}

fn warn(text: impl Into<String>) -> Line {
    Line {
        ok: false,
        text: text.into(),
    }
}

/// Hours since the last real restart. "Shut down" may not reset this, because
/// Fast Startup brings the old Windows session back.
pub fn uptime_hours() -> f64 {
    unsafe { GetTickCount64() as f64 / 3_600_000.0 }
}

/// Free and total RAM in MB.
pub fn memory() -> (u64, u64) {
    unsafe {
        let mut m: MEMORYSTATUSEX = std::mem::zeroed();
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        GlobalMemoryStatusEx(&mut m);
        (m.ullAvailPhys >> 20, m.ullTotalPhys >> 20)
    }
}

/// `None` when the PC has no battery.
pub fn plugged_in() -> Option<bool> {
    unsafe {
        let mut p: SYSTEM_POWER_STATUS = std::mem::zeroed();
        if GetSystemPowerStatus(&mut p) == 0 {
            return None;
        }
        match p.ACLineStatus {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

pub fn run(long_uptime_hours: f64, history: &[Record]) -> Vec<Line> {
    vec![
        power_line(plugged_in()),
        uptime_line(uptime_hours(), long_uptime_hours, history),
        memory_line(memory()),
        wifi_line(),
        ping_line(),
    ]
}

fn power_line(plugged: Option<bool>) -> Line {
    match plugged {
        Some(false) => warn("On battery. Plug in the charger, or FPS will drop a lot."),
        Some(true) => good("Charger is plugged in."),
        None => good("Power: no battery information."),
    }
}

fn uptime_line(hours: f64, long: f64, history: &[Record]) -> Line {
    if hours < long {
        return good(match hours {
            h if h < 1.0 => "PC restarted less than an hour ago.".into(),
            h => format!("PC restarted about {h:.0} h ago."),
        });
    }
    let mut text = format!(
        "PC has been on for {hours:.0} hours. Best fix: Start > Power > Restart, not Shut down."
    );
    if let Some((fresh, stale)) = report::loss_by_uptime(history) {
        if stale > fresh * 1.5 {
            text += &format!(
                " Your packet loss was {stale:.2}% after 20+ hours and {fresh:.2}% after a restart."
            );
        }
    }
    warn(text)
}

fn memory_line((free, total): (u64, u64)) -> Line {
    let text = format!(
        "{:.1} GB of {:.1} GB RAM is free.",
        free as f64 / 1024.0,
        total as f64 / 1024.0
    );
    if free < LOW_RAM_MB {
        warn(text + " Tick big programs in the list below to close them.")
    } else {
        good(text)
    }
}

fn wifi_line() -> Line {
    match Wifi::connected().and_then(|w| w.info()) {
        None => good("No Wi-Fi in use. A cable is the best choice."),
        Some(i) if i.is_2_4_ghz() => warn(format!(
            "Wi-Fi is on 2.4 GHz (signal {}%). A cable or 5 GHz is steadier for games.",
            i.signal
        )),
        Some(i) => good(format!(
            "Wi-Fi is on 5 GHz or higher (signal {}%).",
            i.signal
        )),
    }
}

fn ping_line() -> Line {
    let test = |address: Option<u32>| {
        thread::spawn(move || -> Vec<Option<u32>> {
            let (Some(address), Some(p)) = (address, Pinger::new()) else {
                return Vec::new();
            };
            let mut pings = Vec::new();
            // Some networks never answer pings. Three tries are enough to see that.
            while pings.len() < 20 && (pings.len() < 3 || pings.iter().any(Option::is_some)) {
                thread::sleep(Duration::from_millis(50));
                pings.push(p.ping(address));
            }
            pings
        })
    };
    // Both at once, so the window is ready in about a second.
    let (near, far) = (test(router()), test(Some(INTERNET)));
    describe_pings(
        &near.join().unwrap_or_default(),
        &far.join().unwrap_or_default(),
    )
}

fn describe_pings(near: &[Option<u32>], far: &[Option<u32>]) -> Line {
    let bad = |p: &[Option<u32>]| p.iter().filter(|ping| is_bad(ping)).count();
    let typical = |p: &[Option<u32>]| {
        let mut ms: Vec<u32> = p.iter().flatten().copied().collect();
        ms.sort_unstable();
        ms.get(ms.len() / 2).copied()
    };
    let show = |p: &[Option<u32>]| match typical(p) {
        Some(ms) => format!("{} ms", ms.max(1)),
        None => "no answer".into(),
    };
    let text = format!("Ping: router {}, internet {}.", show(near), show(far));
    if typical(far).is_none() {
        warn(text + " Check your internet connection.")
    } else if typical(near).is_some() && bad(near) > 0 {
        warn(format!(
            "{text} {} of {} router pings were lost or slow. That points to this PC's Wi-Fi or cable.",
            bad(near),
            near.len()
        ))
    } else if bad(far) > 0 {
        warn(format!(
            "{text} {} of {} internet pings were lost or slow. The router was fine.",
            bad(far),
            far.len()
        ))
    } else {
        good(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warns_only_when_something_is_wrong() {
        assert!(power_line(Some(true)).ok && !power_line(Some(false)).ok);
        assert!(uptime_line(3.0, 12.0, &[]).ok && !uptime_line(12.0, 12.0, &[]).ok);
        assert!(memory_line((4000, 7545)).ok && !memory_line((900, 7545)).ok);
        let ok = [Some(1), Some(2), Some(1)];
        assert!(describe_pings(&ok, &ok).ok);
        for bad in [[Some(9), None, Some(9)], [Some(9), Some(240), Some(9)]] {
            let (far, near) = (describe_pings(&ok, &bad), describe_pings(&bad, &bad));
            assert!(!far.ok && far.text.contains("1 of 3 internet pings"));
            assert!(!near.ok && near.text.contains("1 of 3 router pings"));
        }
        assert!(!describe_pings(&ok, &[None, None]).ok);
        // Many routers ignore pings. That is not a problem of the Wi-Fi.
        assert!(describe_pings(&[None, None, None], &ok).ok);
        assert!(!describe_pings(&[], &[]).ok);
    }

    #[test]
    fn quotes_your_own_loss_figures() {
        let r = |uptime_h, packets, lost| Record {
            uptime_h,
            packets,
            lost,
            ..Record::default()
        };
        let line = uptime_line(26.0, 12.0, &[r(2.0, 99_970, 30), r(25.0, 99_840, 160)]);
        assert!(line.text.contains("0.16%") && line.text.contains("0.03%"));
        assert!(!uptime_line(26.0, 12.0, &[]).text.contains('%'));
    }

    #[test]
    fn reads_believable_values() {
        let (free, total) = memory();
        assert!(total > 1000 && free < total);
        assert!(uptime_hours() > 0.0);
    }
}
