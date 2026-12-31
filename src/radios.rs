//! The Wi-Fi and Bluetooth radios. These calls wait for Windows to answer, so
//! they are only made away from the panels' thread.

use windows::core::{Result, HSTRING};
use windows::Devices::Bluetooth::{BluetoothConnectionStatus, BluetoothDevice, BluetoothLEDevice};
use windows::Devices::Enumeration::DeviceInformation;
use windows::Devices::Radios::{Radio, RadioAccessStatus, RadioKind, RadioState};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Wireless,
    Bluetooth,
}

fn of(kind: Kind) -> Result<Option<Radio>> {
    let wanted = match kind {
        Kind::Wireless => RadioKind::WiFi,
        Kind::Bluetooth => RadioKind::Bluetooth,
    };
    for radio in Radio::GetRadiosAsync()?.join()? {
        if radio.Kind()? == wanted {
            return Ok(Some(radio));
        }
    }
    Ok(None)
}

/// Whether the radio is on, or `None` when there is none.
pub fn on(kind: Kind) -> Option<bool> {
    let radio = of(kind).ok()??;
    Some(radio.State().ok()? == RadioState::On)
}

/// Returns whether Windows allowed the change.
pub fn set(kind: Kind, on: bool) -> Result<bool> {
    if Radio::RequestAccessAsync()?.join()? != RadioAccessStatus::Allowed {
        return Ok(false);
    }
    let Some(radio) = of(kind)? else { return Ok(false) };
    let state = if on { RadioState::On } else { RadioState::Off };
    Ok(radio.SetStateAsync(state)?.join()? == RadioAccessStatus::Allowed)
}

fn named(selector: &HSTRING) -> Result<Vec<String>> {
    let found = DeviceInformation::FindAllAsyncAqsFilter(selector)?.join()?;
    Ok(found.into_iter().filter_map(|device| Some(device.Name().ok()?.to_string())).collect())
}

/// The names of the Bluetooth devices connected now.
pub fn connected() -> Vec<String> {
    let connected = BluetoothConnectionStatus::Connected;
    let classic = BluetoothDevice::GetDeviceSelectorFromConnectionStatus(connected);
    let low_energy = BluetoothLEDevice::GetDeviceSelectorFromConnectionStatus(connected);
    let mut names: Vec<String> = [classic, low_energy]
        .into_iter()
        .filter_map(|selector| named(&selector.ok()?).ok())
        .flatten()
        .filter(|name| !name.is_empty())
        .collect();
    names.sort_by_cached_key(|name| name.to_lowercase());
    // A device that speaks both ways is listed by both.
    names.dedup();
    names
}

/// Changes nothing.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    #[test]
    #[ignore = "reads the live radios"]
    fn list_radios() {
        testing::com();
        println!("Wi-Fi on: {:?}", on(Kind::Wireless));
        println!("Bluetooth on: {:?}", on(Kind::Bluetooth));
        println!("connected: {:?}", connected());
    }
}
