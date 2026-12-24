//! Wi-Fi: band and signal, one fresh connection before the game, and no background
//! scanning while it runs. Everything goes through the documented Windows WLAN calls.

use crate::monitor;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::thread::sleep;
use std::time::{Duration, Instant};
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::NetworkManagement::WiFi::{
    dot11_BSS_type_infrastructure, wlan_connection_mode_profile, wlan_interface_state_connected,
    wlan_intf_opcode_background_scan_enabled, wlan_intf_opcode_channel_number,
    wlan_intf_opcode_current_connection, wlan_intf_opcode_media_streaming_mode, WlanCloseHandle,
    WlanConnect, WlanDisconnect, WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle,
    WlanQueryInterface, WlanSetInterface, WLAN_CONNECTION_ATTRIBUTES, WLAN_CONNECTION_PARAMETERS,
    WLAN_INTERFACE_INFO_LIST, WLAN_INTF_OPCODE,
};

pub struct Wifi {
    client: HANDLE,
    adapter: GUID,
    quiet: bool,
}

pub struct Info {
    /// Name of the saved network, only used to connect to the same one again.
    profile: Vec<u16>,
    pub channel: u32,
    pub signal: u32,
}

impl Info {
    pub fn is_2_4_ghz(&self) -> bool {
        (1..=14).contains(&self.channel)
    }
}

impl Drop for Wifi {
    fn drop(&mut self) {
        self.set_quiet(false);
        unsafe { WlanCloseHandle(self.client, null()) };
    }
}

impl Wifi {
    /// The Wi-Fi adapter that is connected right now, if there is one.
    pub fn connected() -> Option<Wifi> {
        unsafe {
            let (mut version, mut client) = (0, null_mut());
            if WlanOpenHandle(2, null(), &mut version, &mut client) != 0 {
                return None;
            }
            let mut wifi = Wifi {
                client,
                adapter: std::mem::zeroed(),
                quiet: false,
            };
            let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
            if WlanEnumInterfaces(client, null(), &mut list) != 0 || list.is_null() {
                return None;
            }
            let adapters = std::slice::from_raw_parts(
                (*list).InterfaceInfo.as_ptr(),
                (*list).dwNumberOfItems as usize,
            );
            let adapter = adapters
                .iter()
                .find(|a| a.isState == wlan_interface_state_connected)
                .map(|a| a.InterfaceGuid);
            WlanFreeMemory(list.cast());
            wifi.adapter = adapter?;
            Some(wifi)
        }
    }

    fn query<T, R>(&self, what: WLAN_INTF_OPCODE, read: impl FnOnce(&T) -> R) -> Option<R> {
        unsafe {
            let (mut size, mut data) = (0u32, null_mut::<c_void>());
            let status = WlanQueryInterface(
                self.client,
                &self.adapter,
                what,
                null(),
                &mut size,
                &mut data,
                null_mut(),
            );
            if status != 0 || data.is_null() {
                return None;
            }
            let big_enough = size as usize >= std::mem::size_of::<T>();
            let result = big_enough.then(|| read(&*data.cast::<T>()));
            WlanFreeMemory(data);
            result
        }
    }

    pub fn info(&self) -> Option<Info> {
        let (profile, signal) = self.query(
            wlan_intf_opcode_current_connection,
            |c: &WLAN_CONNECTION_ATTRIBUTES| {
                (c.isState == wlan_interface_state_connected).then(|| {
                    (
                        c.strProfileName.to_vec(),
                        c.wlanAssociationAttributes.wlanSignalQuality,
                    )
                })
            },
        )??;
        let channel = self.query(wlan_intf_opcode_channel_number, |c: &u32| *c)?;
        Some(Info {
            profile,
            channel,
            signal,
        })
    }

    /// Drops the connection and joins the same saved network again.
    /// Returns how many seconds it took until the network was usable.
    pub fn reconnect(&self) -> Result<f64, String> {
        let info = self.info().ok_or("Wi-Fi is not connected.")?;
        // Some routers never answer pings. Then a route to the internet has to do.
        let pings = router_answers();
        let ready = || match pings {
            true => router_answers(),
            false => monitor::router().is_some(),
        };
        let start = Instant::now();
        let status = unsafe { WlanDisconnect(self.client, &self.adapter, null()) };
        if status != 0 {
            return Err(format!("Windows refused (code {status}). Nothing changed."));
        }
        wait_until(Duration::from_secs(5), || self.info().is_none());
        let same_network = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: info.profile.as_ptr(),
            pDot11Ssid: null_mut(),
            pDesiredBssidList: null_mut(),
            dot11BssType: dot11_BSS_type_infrastructure,
            dwFlags: 0,
        };
        for _ in 0..4 {
            let status = unsafe { WlanConnect(self.client, &self.adapter, &same_network, null()) };
            if status == 0
                && wait_until(Duration::from_secs(12), || self.info().is_some())
                && wait_until(Duration::from_secs(12), ready)
            {
                return Ok(start.elapsed().as_secs_f64());
            }
            sleep(Duration::from_secs(1));
        }
        Err("Wi-Fi did not come back. Click the Wi-Fi icon and choose your network.".into())
    }

    /// Stops Windows from looking for other networks while you play. Windows turns
    /// this off by itself if the connection drops or this program ends.
    pub fn set_quiet(&mut self, on: bool) -> bool {
        if self.quiet == on {
            return on;
        }
        let set = |what: WLAN_INTF_OPCODE, value: i32| unsafe {
            WlanSetInterface(
                self.client,
                &self.adapter,
                what,
                std::mem::size_of::<i32>() as u32,
                (&value as *const i32).cast(),
                null(),
            ) == 0
        };
        let scan = set(wlan_intf_opcode_background_scan_enabled, !on as i32);
        let streaming = set(wlan_intf_opcode_media_streaming_mode, on as i32);
        self.quiet = on && (scan || streaming);
        self.quiet
    }
}

fn router_answers() -> bool {
    let pinger = monitor::Pinger::new();
    match (monitor::router(), pinger) {
        (Some(router), Some(p)) => p.ping(router).is_some(),
        _ => false,
    }
}

fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if done() {
            return true;
        }
        if start.elapsed() >= limit {
            return false;
        }
        sleep(Duration::from_millis(200));
    }
}
