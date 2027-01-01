//! What the computer is connected to, and the wireless networks in reach.

use std::ffi::c_void;

use windows::core::{Result, PCWSTR};
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, HANDLE};
use windows::Win32::NetworkManagement::IpHelper::{GetBestInterface, GetIfEntry2, MIB_IF_ROW2};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::NetworkManagement::WiFi::{
    dot11_BSS_type_any, wlan_connection_mode_profile, WlanCloseHandle, WlanConnect,
    WlanDisconnect, WlanEnumInterfaces, WlanFreeMemory, WlanGetAvailableNetworkList,
    WlanOpenHandle, WlanScan, WLAN_AVAILABLE_NETWORK, WLAN_AVAILABLE_NETWORK_LIST,
    WLAN_CONNECTION_PARAMETERS, WLAN_INTERFACE_INFO_LIST,
};
use windows::Win32::Networking::NetworkListManager::{INetworkListManager, NetworkListManager};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

/// Interface types Windows numbers.
const WIRELESS: u32 = 71;
const CONNECTED: u32 = 1;
const HAS_PROFILE: u32 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Link {
    Wired,
    Wireless,
    #[default]
    Offline,
}

/// The interface the internet is reached through, and its id.
fn route() -> Option<MIB_IF_ROW2> {
    let mut index = 0;
    // A public address, only to ask which way it would go: nothing is sent.
    let address = u32::from_le_bytes([1, 1, 1, 1]);
    if unsafe { GetBestInterface(address, &mut index) } != 0 {
        return None;
    }
    let mut row = MIB_IF_ROW2 { InterfaceIndex: index, ..Default::default() };
    (unsafe { GetIfEntry2(&mut row) }.is_ok() && row.OperStatus == IfOperStatusUp).then_some(row)
}

pub fn link() -> Link {
    match route() {
        Some(row) if row.Type == WIRELESS => Link::Wireless,
        Some(_) => Link::Wired,
        None => Link::Offline,
    }
}

/// What Windows calls the network in use: for wireless, its name. COM must be
/// set up on the calling thread.
pub fn name() -> Option<String> {
    let adapter = route()?.InterfaceGuid;
    let found = || -> Result<Option<String>> {
        unsafe {
            let manager: INetworkListManager =
                CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL)?;
            let all = manager.GetNetworkConnections()?;
            loop {
                let mut next = [None];
                all.Next(&mut next, None)?;
                let Some(connection) = next[0].take() else { return Ok(None) };
                if connection.GetAdapterId()? == adapter {
                    return Ok(Some(connection.GetNetwork()?.GetName()?.to_string()));
                }
            }
        }
    };
    found().ok().flatten()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Network {
    pub name: String,
    /// From 0 to 100.
    pub signal: u32,
    pub connected: bool,
    /// The saved settings that join it, if there are any.
    pub profile: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Wireless {
    /// There is no wireless adapter.
    #[default]
    Absent,
    /// Windows lists networks only to programs allowed to know the location.
    Hidden,
    Networks(Vec<Network>),
}

/// The open wireless service, with its first adapter.
struct Service {
    handle: HANDLE,
    adapter: windows::core::GUID,
}

impl Drop for Service {
    fn drop(&mut self) {
        unsafe { WlanCloseHandle(self.handle, None) };
    }
}

impl Service {
    fn open() -> Option<Self> {
        let (mut version, mut handle) = (0, HANDLE::default());
        if unsafe { WlanOpenHandle(2, None, &mut version, &mut handle) } != 0 {
            return None;
        }
        let mut service = Self { handle, adapter: Default::default() };
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        if unsafe { WlanEnumInterfaces(handle, None, &mut list) } != 0 || list.is_null() {
            return None;
        }
        // SAFETY: Windows filled in the list, which holds that many entries.
        let found = unsafe {
            let first = ((*list).dwNumberOfItems > 0).then(|| (*list).InterfaceInfo[0]);
            WlanFreeMemory(list as *const c_void);
            first
        };
        service.adapter = found?.InterfaceGuid;
        Some(service)
    }
}

fn describe(network: &WLAN_AVAILABLE_NETWORK) -> Option<Network> {
    let ssid = &network.dot11Ssid;
    let length = (ssid.uSSIDLength as usize).min(ssid.ucSSID.len());
    let name = String::from_utf8_lossy(&ssid.ucSSID[..length]).into_owned();
    if name.is_empty() {
        return None;
    }
    let profile = (network.dwFlags & HAS_PROFILE != 0).then(|| {
        let end = network.strProfileName.iter().position(|&unit| unit == 0);
        String::from_utf16_lossy(&network.strProfileName[..end.unwrap_or(0)])
    });
    Some(Network {
        name,
        signal: network.wlanSignalQuality,
        connected: network.dwFlags & CONNECTED != 0,
        profile,
    })
}

/// One entry to a name, the one in use and the saved ones first, then by
/// strength.
fn tidy(mut networks: Vec<Network>) -> Vec<Network> {
    networks.sort_by_key(|network| {
        (!network.connected, network.profile.is_none(), 100 - network.signal.min(100))
    });
    let mut seen: Vec<String> = Vec::new();
    networks.retain(|network| {
        let new = !seen.contains(&network.name);
        seen.push(network.name.clone());
        new
    });
    networks
}

pub fn wireless() -> Wireless {
    let Some(service) = Service::open() else { return Wireless::Absent };
    let mut list: *mut WLAN_AVAILABLE_NETWORK_LIST = std::ptr::null_mut();
    let asked = unsafe {
        WlanGetAvailableNetworkList(service.handle, &service.adapter, 0, None, &mut list)
    };
    if asked == ERROR_ACCESS_DENIED.0 {
        return Wireless::Hidden;
    }
    if asked != 0 || list.is_null() {
        return Wireless::Networks(Vec::new());
    }
    // SAFETY: `list` is non-null here (checked above) and owned by WLAN API.
    // Entries are contiguous, with count reported by `dwNumberOfItems`.
    let found = unsafe {
        let count = (*list).dwNumberOfItems as usize;
        let found = if count == 0 {
            Vec::new()
        } else {
            let first = std::ptr::addr_of!((*list).Network) as *const WLAN_AVAILABLE_NETWORK;
            std::slice::from_raw_parts(first, count)
                .iter()
                .filter_map(describe)
                .collect()
        };
        WlanFreeMemory(list as *const c_void);
        found
    };
    Wireless::Networks(tidy(found))
}

/// Looks for networks again. The answer arrives a few seconds later.
pub fn scan() {
    if let Some(service) = Service::open() {
        unsafe { WlanScan(service.handle, &service.adapter, None, None, None) };
    }
}

/// Joins a network with its saved settings.
pub fn connect(profile: &str) -> bool {
    let Some(service) = Service::open() else { return false };
    let profile: Vec<u16> = profile.encode_utf16().chain([0]).collect();
    let how = WLAN_CONNECTION_PARAMETERS {
        wlanConnectionMode: wlan_connection_mode_profile,
        strProfile: PCWSTR(profile.as_ptr()),
        dot11BssType: dot11_BSS_type_any,
        ..Default::default()
    };
    unsafe { WlanConnect(service.handle, &service.adapter, &how, None) == 0 }
}

pub fn disconnect() {
    if let Some(service) = Service::open() {
        unsafe { WlanDisconnect(service.handle, &service.adapter, None) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    fn network(name: &str, signal: u32, connected: bool, saved: bool) -> Network {
        Network { name: name.into(), signal, connected, profile: saved.then(|| name.into()) }
    }

    #[test]
    fn networks_are_listed_once_with_yours_first() {
        let found = tidy(vec![
            network("Cafe", 90, false, false),
            network("Home", 40, false, true),
            network("Home", 70, true, true),
            network("Shop", 95, false, false),
        ]);
        let names: Vec<&str> = found.iter().map(|network| network.name.as_str()).collect();
        assert_eq!(names, ["Home", "Shop", "Cafe"]);
        assert_eq!(found[0].signal, 70);
    }

    /// Changes nothing.
    #[test]
    #[ignore = "reads the live network"]
    fn list_network() {
        testing::com();
        println!("{:?} {:?}", link(), name());
        println!("{:?}", wireless());
    }
}
