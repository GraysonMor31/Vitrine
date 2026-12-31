//! The installed apps, as Windows' own "All apps" list has them: the shell's
//! Applications folder, which covers both desktop programs and Store apps.

use std::path::Path;

use windows::core::{Interface, Result, HSTRING, PCSTR, PSTR, PWSTR};
use windows::Win32::Foundation::{HWND, PROPERTYKEY};
use windows::Win32::Storage::EnhancedStorage::{PKEY_FileDescription, PKEY_Link_TargetParsingPath};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    BHID_EnumItems, BHID_SFUIObject, IContextMenu, FOLDERID_AppsFolder, IEnumShellItems,
    IShellItem, IShellItem2, SHCreateItemFromParsingName, SHGetKnownFolderItem,
    CMINVOKECOMMANDINFO, GCS_VERBW, KF_FLAG_DEFAULT, SIGDN, SIGDN_NORMALDISPLAY,
    SIGDN_PARENTRELATIVEPARSING,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, GetMenuItemCount, GetMenuItemID, HMENU, SW_SHOWNORMAL,
};

use crate::config::expand_env;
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

fn item(path: &str) -> Option<IShellItem> {
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(path), None) }.ok()
}

/// What Windows' own menu for an app can do that Vitrine's passes on to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    RunAsAdmin,
    Uninstall,
}

impl Action {
    /// Whether the shell's verb of this name is this action. Desktop and Store
    /// apps differ in case, and optional Windows features prefix theirs.
    fn is_verb(self, verb: &str) -> bool {
        let names: &[&str] = match self {
            Self::RunAsAdmin => &["runas"],
            Self::Uninstall => &["uninstall", "Feature.Uninstall"],
        };
        names.iter().any(|name| verb.eq_ignore_ascii_case(name))
    }
}

/// The actions Windows offers for one item, kept to carry one of them out.
pub struct Offer {
    context: IContextMenu,
    /// The shell's menu, which lives as long as `context` may be asked things.
    menu: HMENU,
    verbs: Vec<(Action, String)>,
}

impl Drop for Offer {
    fn drop(&mut self) {
        let _ = unsafe { DestroyMenu(self.menu) };
    }
}

/// Asks Windows what can be done with the item at `path`. Other programs add to
/// these menus, so this can pump messages.
pub fn offer(path: &str) -> Option<Offer> {
    /// The first of the ids the shell may give its entries.
    const FIRST: u32 = 1;
    let context: IContextMenu =
        unsafe { item(path)?.BindToHandler(None, &BHID_SFUIObject) }.ok()?;
    let mut offer = Offer { context, menu: unsafe { CreatePopupMenu() }.ok()?, verbs: Vec::new() };
    let filled = unsafe { offer.context.QueryContextMenu(offer.menu, 0, FIRST, 0x7fff, 0) };
    filled.ok().ok()?;
    for at in 0..unsafe { GetMenuItemCount(Some(offer.menu)) } {
        let id = unsafe { GetMenuItemID(offer.menu, at) };
        // Separators and submenus have no id of their own.
        if id == u32::MAX || id < FIRST {
            continue;
        }
        let mut name = [0u16; 128];
        let asked = unsafe {
            offer.context.GetCommandString(
                (id - FIRST) as usize,
                GCS_VERBW,
                None,
                PSTR(name.as_mut_ptr().cast()),
                name.len() as u32,
            )
        };
        let end = name.iter().position(|&unit| unit == 0).unwrap_or(0);
        let verb = String::from_utf16_lossy(&name[..end]);
        let action = [Action::RunAsAdmin, Action::Uninstall]
            .into_iter()
            .find(|action| action.is_verb(&verb));
        if let (Ok(()), Some(action)) = (asked, action) {
            offer.verbs.push((action, verb));
        }
    }
    Some(offer)
}

impl Offer {
    pub fn has(&self, action: Action) -> bool {
        self.verbs.iter().any(|(offered, _)| *offered == action)
    }

    /// Does what choosing it in Windows' own menu would, with `owner` as the
    /// window behind any prompt.
    pub fn invoke(&self, action: Action, owner: HWND) -> Result<()> {
        let Some((_, verb)) = self.verbs.iter().find(|(offered, _)| *offered == action) else {
            return Ok(());
        };
        let verb = format!("{verb}\0");
        let command = CMINVOKECOMMANDINFO {
            cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
            hwnd: owner,
            lpVerb: PCSTR(verb.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        unsafe { self.context.InvokeCommand(&command) }
    }
}

/// Whether there is still something to open at `path`, which is a file system
/// path or a `shell:` one.
pub fn exists(path: &str) -> bool {
    match path.get(..6) {
        Some(start) if start.eq_ignore_ascii_case("shell:") => item(path).is_some(),
        _ => Path::new(path).exists(),
    }
}

/// Settings paths with variables expanded, less the ones that are gone.
pub fn present<'a>(paths: impl IntoIterator<Item = &'a String>) -> Vec<String> {
    paths
        .into_iter()
        .map(|raw| expand_env(raw, |name| std::env::var(name).ok()))
        .filter(|path| exists(path))
        .collect()
}

/// The program an installed app's shortcut starts, if that is all it does.
pub fn target(path: &str) -> Option<String> {
    if search::passes_arguments(path) {
        return None;
    }
    property(&item(path)?, &PKEY_Link_TargetParsingPath)
}

/// What to call a pinned item that is not one of the installed apps: the
/// program's own description, else the name Explorer shows.
pub fn label(path: &str) -> String {
    item(path)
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

    use super::Action;
    use crate::testing;

    #[test]
    fn only_what_is_still_there_is_present() {
        testing::com();
        let folder = testing::Folder::new();
        let there = folder.file("tool.txt", "");
        std::env::set_var("VITRINE_TEST_APPS", folder.path());
        let paths = [
            "%VITRINE_TEST_APPS%\\tool.txt".to_string(),
            "%VITRINE_TEST_APPS%\\gone.txt".to_string(),
            "shell:AppsFolder\\No.Such_app!App".to_string(),
        ];
        assert_eq!(super::present(&paths), std::slice::from_ref(&there));
        assert!(super::exists(&there) && !super::exists("C:\\no\\such\\file"));
    }

    #[test]
    fn shell_verbs_are_known_however_they_are_spelled() {
        assert!(Action::RunAsAdmin.is_verb("RunAs") && Action::RunAsAdmin.is_verb("runas"));
        assert!(Action::Uninstall.is_verb("Uninstall"));
        assert!(Action::Uninstall.is_verb("Feature.Uninstall"));
        assert!(!Action::RunAsAdmin.is_verb("runasuser") && !Action::Uninstall.is_verb("open"));
    }

    /// Only asks: nothing is run.
    #[test]
    fn a_program_can_be_elevated_but_a_loose_one_not_uninstalled() {
        testing::com();
        let offer = super::offer("C:\\Windows\\System32\\cmd.exe").expect("a menu");
        assert!(offer.has(Action::RunAsAdmin));
        assert!(!offer.has(Action::Uninstall));
        assert!(super::offer("C:\\no\\such\\file").is_none());
    }

    #[test]
    fn a_program_is_called_what_it_says_it_is() {
        testing::com();
        assert_eq!(super::label("C:\\Windows\\explorer.exe"), "Windows Explorer");
        // What cannot be read is called by its path.
        assert_eq!(super::label("C:\\no\\such\\file"), "C:\\no\\such\\file");
        // A shortcut that passes arguments stands for itself only.
        assert_eq!(super::target("shell:AppsFolder\\Microsoft.AutoGenerated.{1}"), None);
    }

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
            let offer = super::offer(&app.path);
            let has = |action| offer.as_ref().is_some_and(|offer| offer.has(action));
            let (admin, uninstall) = (has(Action::RunAsAdmin), has(Action::Uninstall));
            println!(
                "{} | {} | {:?} | admin {admin}, uninstall {uninstall}{note}",
                app.name, app.path, app.target
            );
        }
        for path in ["C:\\Windows\\explorer.exe", "C:\\Windows\\System32\\cmd.exe"] {
            println!("{path} -> {}", super::label(path));
        }
    }
}
