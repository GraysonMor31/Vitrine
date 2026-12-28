//! The installed apps, as Windows' own "All apps" list has them: the shell's
//! Applications folder, which covers both desktop programs and Store apps.

use windows::core::{Interface, Result, HSTRING, PWSTR};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Storage::EnhancedStorage::{PKEY_FileDescription, PKEY_Link_TargetParsingPath};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, IShellItem2,
    SHCreateItemFromParsingName, SHGetKnownFolderItem, KF_FLAG_DEFAULT, SIGDN,
    SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
};

use crate::search::{self, App};

/// Takes ownership of a string the shell allocated.
fn take(text: PWSTR) -> String {
    unsafe {
        let value = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0 as *const _));
        value
    }
}

fn name_of(item: &IShellItem, kind: SIGDN) -> Option<String> {
    unsafe { item.GetDisplayName(kind) }.ok().map(take).filter(|name| !name.is_empty())
}

fn property(item: &IShellItem, key: &PROPERTYKEY) -> Option<String> {
    let item: IShellItem2 = item.cast().ok()?;
    unsafe { item.GetString(key) }.ok().map(take).filter(|value| !value.is_empty())
}

/// Every installed app, sorted by name.
pub fn installed() -> Result<Vec<App>> {
    let mut apps = Vec::new();
    unsafe {
        let folder: IShellItem =
            SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        loop {
            let mut next = [None];
            let mut fetched = 0;
            items.Next(&mut next, Some(&mut fetched))?;
            let Some(item) = next[0].take() else { break };
            let (Some(name), Some(id)) = (
                name_of(&item, SIGDN_NORMALDISPLAY),
                name_of(&item, SIGDN_PARENTRELATIVEPARSING),
            ) else {
                continue;
            };
            apps.push(App {
                name,
                path: format!("shell:AppsFolder\\{id}"),
                target: property(&item, &PKEY_Link_TargetParsingPath),
            });
        }
    }
    search::sort(&mut apps);
    Ok(apps)
}

/// What to call a pinned item that is not one of the installed apps: the
/// program's own description, else the name Explorer shows.
pub fn label(path: &str) -> String {
    let item: Result<IShellItem> =
        unsafe { SHCreateItemFromParsingName(&HSTRING::from(path), None) };
    item.ok()
        .and_then(|item| {
            property(&item, &PKEY_FileDescription).or_else(|| name_of(&item, SIGDN_NORMALDISPLAY))
        })
        .unwrap_or_else(|| path.to_string())
}

#[cfg(test)]
mod tests {
    use windows::core::{Result, HSTRING};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{IShellItem, SHCreateItemFromParsingName};

    /// Changes nothing. Run with `-- --ignored --nocapture` to see what the
    /// Start menu would list and how long the list takes to read.
    #[test]
    #[ignore = "reads the installed apps"]
    fn list_installed_apps() {
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        for pass in 1..=2 {
            let started = std::time::Instant::now();
            let apps = super::installed().unwrap();
            println!("pass {pass}: {} apps in {:?}", apps.len(), started.elapsed());
        }
        for app in super::installed().unwrap() {
            // The menu takes each icon by this path.
            let path = HSTRING::from(app.path.as_str());
            let found: Result<IShellItem> = unsafe { SHCreateItemFromParsingName(&path, None) };
            let note = if found.is_ok() { "" } else { "  <- path does not resolve" };
            println!("{} | {} | {:?}{note}", app.name, app.path, app.target);
        }
        for path in ["C:\\Windows\\explorer.exe", "C:\\Windows\\System32\\cmd.exe"] {
            println!("{path} -> {}", super::label(path));
        }
    }
}
