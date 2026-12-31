//! The volume, the sound devices and what each program is playing at, through
//! Windows' Core Audio. COM must be set up on the calling thread.

use std::ffi::c_void;

use windows::core::{Interface, Result, GUID, HRESULT, HSTRING, IUnknown, IUnknown_Vtbl, PCWSTR, PWSTR};
use windows::Media::Audio::{
    SetDefaultSpatialAudioFormatStatus, SpatialAudioDeviceConfiguration, SpatialAudioFormatSubtype,
};
use windows::Media::Devices::{AudioDeviceRole, MediaDevice};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::S_OK;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eCapture, eCommunications, eConsole, eMultimedia, eRender, AudioSessionStateExpired, EDataFlow,
    IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator,
    ISimpleAudioVolume, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoTaskMemFree, CLSCTX_ALL, STGM_READ,
};

use crate::windows_list;

#[derive(Clone, Debug, PartialEq)]
pub struct Volume {
    /// From 0 to 1.
    pub level: f32,
    pub muted: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
}

/// One program's place in the volume mixer.
#[derive(Clone, Debug, PartialEq)]
pub struct AppVolume {
    /// The program's path in lower case, or empty for Windows' own sounds.
    pub key: String,
    pub name: String,
    pub volume: Volume,
}

/// Which way sound goes through the device asked about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Output,
    Microphone,
}

impl Flow {
    fn data(self) -> EDataFlow {
        match self {
            Self::Output => eRender,
            Self::Microphone => eCapture,
        }
    }
}

fn enumerator() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn chosen(flow: Flow) -> Result<IMMDevice> {
    unsafe { enumerator()?.GetDefaultAudioEndpoint(flow.data(), eConsole) }
}

fn endpoint(flow: Flow) -> Result<IAudioEndpointVolume> {
    unsafe { chosen(flow)?.Activate(CLSCTX_ALL, None) }
}

/// The volume of the default device, or `None` when there is none.
pub fn volume(flow: Flow) -> Option<Volume> {
    let endpoint = endpoint(flow).ok()?;
    unsafe {
        Some(Volume {
            level: endpoint.GetMasterVolumeLevelScalar().ok()?,
            muted: endpoint.GetMute().ok()?.as_bool(),
        })
    }
}

pub fn set_level(level: f32) -> Result<()> {
    let endpoint = endpoint(Flow::Output)?;
    unsafe { endpoint.SetMasterVolumeLevelScalar(level.clamp(0.0, 1.0), std::ptr::null()) }
}

pub fn set_muted(flow: Flow, muted: bool) -> Result<()> {
    let endpoint = endpoint(flow)?;
    unsafe { endpoint.SetMute(muted, std::ptr::null()) }
}

/// Takes ownership of a string Windows allocated.
fn take(text: PWSTR) -> String {
    unsafe {
        let value = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0 as *const c_void));
        value
    }
}

fn describe(device: &IMMDevice) -> Result<Device> {
    unsafe {
        let id = take(device.GetId()?);
        let store = device.OpenPropertyStore(STGM_READ)?;
        let name = store.GetValue(&PKEY_Device_FriendlyName)?.to_string();
        Ok(Device { id, name })
    }
}

/// The devices sound can be played through, and the id of the one in use.
pub fn outputs() -> (Vec<Device>, String) {
    let found = || -> Result<Vec<Device>> {
        unsafe {
            let all = enumerator()?.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
            Ok((0..all.GetCount()?)
                .filter_map(|at| describe(&all.Item(at).ok()?).ok())
                .collect())
        }
    };
    let current = chosen(Flow::Output).and_then(|device| describe(&device));
    (found().unwrap_or_default(), current.map(|device| device.id).unwrap_or_default())
}

/// Windows publishes no way to choose the default device. This is the interface
/// its own sound settings use, which the volume tools have relied on since
/// Windows 7. Only the last method here is ever called.
#[windows::core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: IUnknown {
    unsafe fn mix_format(&self) -> HRESULT;
    unsafe fn device_format(&self) -> HRESULT;
    unsafe fn reset_device_format(&self) -> HRESULT;
    unsafe fn set_device_format(&self) -> HRESULT;
    unsafe fn processing_period(&self) -> HRESULT;
    unsafe fn set_processing_period(&self) -> HRESULT;
    unsafe fn share_mode(&self) -> HRESULT;
    unsafe fn set_share_mode(&self) -> HRESULT;
    unsafe fn property_value(&self) -> HRESULT;
    unsafe fn set_property_value(&self) -> HRESULT;
    unsafe fn set_default_endpoint(&self, id: PCWSTR, role: u32) -> HRESULT;
}

const POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

/// Makes a device the one everything plays through.
pub fn set_output(id: &str) -> Result<()> {
    let id = HSTRING::from(id);
    unsafe {
        let policy: IPolicyConfig = CoCreateInstance(&POLICY_CONFIG, None, CLSCTX_ALL)?;
        for role in [eConsole, eMultimedia, eCommunications] {
            policy.set_default_endpoint(PCWSTR(id.as_ptr()), role.0 as u32).ok()?;
        }
    }
    Ok(())
}

/// The program's file name without `.exe`, to call it when it gives no name.
fn stem(path: &str) -> String {
    let file = path.rsplit('\\').next().unwrap_or_default();
    file.rsplit_once('.').map_or(file, |(stem, _)| stem).to_string()
}

/// Every session of the default output, with the program it belongs to.
fn sessions() -> Result<Vec<(String, String, ISimpleAudioVolume)>> {
    let mut found = Vec::new();
    unsafe {
        let manager: IAudioSessionManager2 = chosen(Flow::Output)?.Activate(CLSCTX_ALL, None)?;
        let all = manager.GetSessionEnumerator()?;
        for at in 0..all.GetCount()? {
            let session: IAudioSessionControl2 = all.GetSession(at)?.cast()?;
            if session.GetState()? == AudioSessionStateExpired {
                continue;
            }
            let control: ISimpleAudioVolume = session.cast()?;
            if session.IsSystemSoundsSession() == S_OK {
                found.push((String::new(), "System sounds".to_string(), control));
                continue;
            }
            let Ok(process) = session.GetProcessId() else { continue };
            let path = windows_list::program(process);
            if path.is_empty() {
                continue;
            }
            // Names that begin with @ point into a program's resources.
            let given = session.GetDisplayName().map(take).unwrap_or_default();
            let name = if given.is_empty() || given.starts_with('@') {
                stem(&path)
            } else {
                given
            };
            found.push((path.to_lowercase(), name, control));
        }
    }
    Ok(found)
}

/// The mixer: one entry to a program, however many sounds it has open.
pub fn apps() -> Vec<AppVolume> {
    let mut apps: Vec<AppVolume> = Vec::new();
    for (key, name, control) in sessions().unwrap_or_default() {
        if apps.iter().any(|app| app.key == key) {
            continue;
        }
        let read = unsafe { (control.GetMasterVolume(), control.GetMute()) };
        if let (Ok(level), Ok(muted)) = read {
            apps.push(AppVolume { key, name, volume: Volume { level, muted: muted.as_bool() } });
        }
    }
    // Windows' own sounds go last.
    apps.sort_by_cached_key(|app| (app.key.is_empty(), app.name.to_lowercase()));
    apps
}

pub fn set_app_level(key: &str, level: f32) -> Result<()> {
    for (_, _, control) in sessions()?.iter().filter(|session| session.0 == key) {
        unsafe { control.SetMasterVolume(level.clamp(0.0, 1.0), std::ptr::null())? };
    }
    Ok(())
}

pub fn set_app_muted(key: &str, muted: bool) -> Result<()> {
    for (_, _, control) in sessions()?.iter().filter(|session| session.0 == key) {
        unsafe { control.SetMute(muted, std::ptr::null())? };
    }
    Ok(())
}

fn spatial_device() -> Result<SpatialAudioDeviceConfiguration> {
    let id = MediaDevice::GetDefaultAudioRenderId(AudioDeviceRole::Default)?;
    SpatialAudioDeviceConfiguration::GetForDeviceId(&id)
}

/// Whether Windows Sonic for Headphones is on for the output in use, or `None`
/// when that device cannot have it.
pub fn sonic() -> Option<bool> {
    let device = spatial_device().ok()?;
    let format = SpatialAudioFormatSubtype::WindowsSonic().ok()?;
    let supported = device.IsSpatialAudioSupported().ok()?
        && device.IsSpatialAudioFormatSupported(&format).ok()?;
    if !supported {
        return None;
    }
    let active = device.ActiveSpatialAudioFormat().ok()?.to_string();
    Some(active.eq_ignore_ascii_case(&format.to_string()))
}

/// How Windows names "no spatial sound". It turns down an empty name.
const NO_SPATIAL_SOUND: &str = "{00000000-0000-0000-0000-000000000000}";

/// Turns Windows Sonic on or off. Returns whether Windows allowed it: its
/// documentation reserves a format to the program that owns it.
pub fn set_sonic(on: bool) -> Result<bool> {
    // Every sound on the device restarts, even for the choice already made.
    if sonic() == Some(on) {
        return Ok(true);
    }
    let format = if on {
        SpatialAudioFormatSubtype::WindowsSonic()?
    } else {
        HSTRING::from(NO_SPATIAL_SOUND)
    };
    let answer = spatial_device()?.SetDefaultSpatialAudioFormatAsync(&format)?.join()?;
    Ok(answer.Status()? == SetDefaultSpatialAudioFormatStatus::Succeeded)
}

/// These read your sound devices and change nothing.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    #[test]
    fn a_program_is_called_by_its_file() {
        assert_eq!(stem("c:\\apps\\Spotify.exe"), "Spotify");
        assert_eq!(stem("tool"), "tool");
        assert_eq!(stem(""), "");
    }

    #[test]
    #[ignore = "reads the live sound devices"]
    fn list_sound() {
        testing::com();
        println!("output {:?}", volume(Flow::Output));
        println!("microphone {:?}", volume(Flow::Microphone));
        let (devices, current) = outputs();
        for device in devices {
            println!("{} {}", if device.id == current { "*" } else { " " }, device.name);
        }
        for app in apps() {
            println!("mixer: {} {:?}", app.name, app.volume);
        }
        println!("sonic: {:?}", sonic());
    }
}
