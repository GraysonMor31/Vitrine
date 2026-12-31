//! The desktop wallpaper, through the same interface Windows' own settings use.
//!
//! These calls go to Explorer and can pump messages, so make them with no app
//! state borrowed.

use std::path::Path;
use std::thread::sleep;
use std::time::Duration;

use windows::core::{Result, HSTRING, PCWSTR, PWSTR};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};
use windows::Win32::UI::Shell::{
    DesktopWallpaper, FOLDERID_Pictures, IDesktopWallpaper, IShellItem, IShellItemArray,
    SHCreateItemFromParsingName, SHCreateShellItemArrayFromShellItem, SHGetKnownFolderPath,
    DESKTOP_SLIDESHOW_OPTIONS, DESKTOP_WALLPAPER_POSITION, DSD_FORWARD, DSS_SLIDESHOW, DWPOS_CENTER,
    DWPOS_FILL, DWPOS_FIT, DWPOS_SPAN, DWPOS_STRETCH, DWPOS_TILE, KF_FLAG_DEFAULT,
};

/// How many pictures the settings list at most.
const MOST: usize = 300;
const EXTENSIONS: [&str; 7] = ["jpg", "jpeg", "png", "bmp", "gif", "webp", "heic"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// "Fit" is what Windows calls that one.
#[allow(clippy::enum_variant_names)]
pub enum Fit {
    #[default]
    Fill,
    Fit,
    Stretch,
    Tile,
    Center,
    Span,
}

impl Fit {
    pub const ALL: [Self; 6] =
        [Self::Fill, Self::Fit, Self::Stretch, Self::Tile, Self::Center, Self::Span];

    pub fn label(self) -> &'static str {
        match self {
            Self::Fill => "Fill",
            Self::Fit => "Fit",
            Self::Stretch => "Stretch",
            Self::Tile => "Tile",
            Self::Center => "Center",
            Self::Span => "Span",
        }
    }

    fn position(self) -> DESKTOP_WALLPAPER_POSITION {
        match self {
            Self::Fill => DWPOS_FILL,
            Self::Fit => DWPOS_FIT,
            Self::Stretch => DWPOS_STRETCH,
            Self::Tile => DWPOS_TILE,
            Self::Center => DWPOS_CENTER,
            Self::Span => DWPOS_SPAN,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct State {
    /// Device paths of the displays that are plugged in.
    pub monitors: Vec<String>,
    /// The picture on each of them.
    pub current: Vec<String>,
    pub fit: Fit,
    /// Milliseconds between pictures, while a slideshow runs.
    pub slideshow: Option<u32>,
}

fn desktop() -> Result<IDesktopWallpaper> {
    unsafe { CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL) }
}

/// Copies a string the shell allocated, and frees it.
fn take(text: PWSTR) -> String {
    let copy = unsafe { text.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(text.0 as *const _)) };
    copy
}

pub fn state() -> Result<State> {
    let desktop = desktop()?;
    let mut state = State::default();
    unsafe {
        for index in 0..desktop.GetMonitorDevicePathCount()? {
            let id = take(desktop.GetMonitorDevicePathAt(index)?);
            let wide = HSTRING::from(&id);
            // Displays seen before but not plugged in have no rectangle.
            if desktop.GetMonitorRECT(&wide).is_err() {
                continue;
            }
            let picture = desktop.GetWallpaper(&wide).map(take).unwrap_or_default();
            state.monitors.push(id);
            state.current.push(picture);
        }
        let position = desktop.GetPosition()?;
        state.fit = Fit::ALL.into_iter().find(|f| f.position() == position).unwrap_or_default();
        if desktop.GetStatus()?.0 & DSS_SLIDESHOW.0 != 0 {
            let mut options = DESKTOP_SLIDESHOW_OPTIONS::default();
            let mut tick = 0;
            desktop.GetSlideshowOptions(&mut options, &mut tick)?;
            state.slideshow = Some(tick);
        }
    }
    Ok(state)
}

/// Puts `picture` on one display, or on all of them. Ends a slideshow.
pub fn set(monitor: Option<&str>, picture: &str) -> Result<()> {
    let desktop = desktop()?;
    let picture = HSTRING::from(picture);
    unsafe {
        match monitor {
            Some(id) => desktop.SetWallpaper(&HSTRING::from(id), &picture),
            None => desktop.SetWallpaper(PCWSTR::null(), &picture),
        }
    }
}

pub fn set_fit(fit: Fit) -> Result<()> {
    unsafe { desktop()?.SetPosition(fit.position()) }
}

/// Has Windows go through the pictures in `folder`.
pub fn slideshow(folder: &str, milliseconds: u32) -> Result<()> {
    let desktop = desktop()?;
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(folder), None)?;
        let items: IShellItemArray = SHCreateShellItemArrayFromShellItem(&item)?;
        desktop.SetSlideshow(&items)?;
        desktop.SetSlideshowOptions(DESKTOP_SLIDESHOW_OPTIONS::default(), milliseconds)?;
        // The desktop stays black until the first interval is up unless the
        // slideshow is moved on, which Windows refuses until it has started:
        // about a second.
        for _ in 0..10 {
            if desktop.AdvanceSlideshow(PCWSTR::null(), DSD_FORWARD).is_ok() {
                break;
            }
            sleep(Duration::from_millis(300));
        }
    }
    Ok(())
}

fn is_picture(path: &Path) -> bool {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    EXTENSIONS.iter().any(|known| known.eq_ignore_ascii_case(extension))
}

/// The pictures in `folder` and the folders directly inside it, by name.
pub fn pictures(folder: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut inner = Vec::new();
    let mut read = |folder: &Path, inner: Option<&mut Vec<_>>| {
        let Ok(entries) = std::fs::read_dir(folder) else { return };
        let mut entries: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
        entries.sort();
        let mut folders = Vec::new();
        for path in entries {
            if path.is_dir() {
                folders.push(path);
            } else if is_picture(&path) && found.len() < MOST {
                found.push(path.to_string_lossy().into_owned());
            }
        }
        if let Some(inner) = inner {
            *inner = folders;
        }
    };
    read(Path::new(folder), Some(&mut inner));
    for folder in inner {
        read(&folder, None);
    }
    found
}

/// The user's Pictures folder, where the settings look to begin with.
pub fn pictures_folder() -> String {
    unsafe { SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DEFAULT, None) }
        .map(take)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

    use super::*;
    use crate::testing::Folder;

    #[test]
    fn each_fit_has_its_own_name_and_position() {
        for (at, fit) in Fit::ALL.into_iter().enumerate() {
            for other in &Fit::ALL[at + 1..] {
                assert_ne!(fit.label(), other.label());
                assert_ne!(fit.position(), other.position());
            }
        }
    }

    #[test]
    fn pictures_are_listed_by_name_one_folder_deep() {
        let folder = Folder::new();
        let root = folder.path();
        std::fs::create_dir_all(root.join("more").join("deeper")).unwrap();
        for name in ["b.PNG", "a.jpg", "notes.txt", "more/c.webp", "more/deeper/d.jpg"] {
            folder.file(name, "");
        }
        let found: Vec<String> = pictures(&root.to_string_lossy())
            .iter()
            .map(|path| {
                Path::new(path).file_name().unwrap().to_string_lossy().into_owned()
            })
            .collect();
        assert_eq!(found, ["a.jpg", "b.PNG", "c.webp"]);
        assert!(pictures("C:\\no\\such\\folder").is_empty());
    }

    #[test]
    #[ignore = "reads the live desktop"]
    fn read_wallpaper_state() {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().unwrap();
        println!("{:#?}", super::state().unwrap());
        let folder = super::pictures_folder();
        println!("{folder}: {} pictures", super::pictures(&folder).len());
    }
}
