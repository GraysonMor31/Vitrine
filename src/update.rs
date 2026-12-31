//! Newer releases, from the project's page on GitHub. Nothing is asked until the
//! user asks, and nothing is run that does not match the checksum GitHub gives
//! for it.

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Mutex, PoisonError};

use windows::core::{Result, HSTRING};
use windows::Data::Json::{JsonArray, JsonObject};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::http;

/// Posted to the window that asked, when there is news to [`take`].
pub const UPDATE_MESSAGE: u32 = WM_APP + 11;

/// The version running.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const API: &str = "api.github.com";
const RELEASES: &str = "/repos/GraysonMor31/Vitrine/releases?per_page=10";
const SITE: &str = "github.com";
/// Where every download must come from.
const DOWNLOADS: &str = "/GraysonMor31/Vitrine/releases/download/";
/// The page a release is described on, less its tag.
const PAGE: &str = "https://github.com/GraysonMor31/Vitrine/releases/tag/";

/// Far more than the list of releases needs.
const LIST_LIMIT: usize = 1024 * 1024;
/// The setup program is under 3 MB.
const SETUP_LIMIT: usize = 32 * 1024 * 1024;

/// A release that can be installed.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    tag: String,
    /// The setup program's path on GitHub.
    path: String,
    sha256: [u8; 32],
}

impl Release {
    pub fn page(&self) -> String {
        format!("{PAGE}{}", self.tag)
    }

    /// Stands in for one in tests of what is drawn and clicked.
    #[cfg(test)]
    pub fn example(version: &str) -> Self {
        Self {
            version: version.into(),
            tag: format!("v{version}"),
            path: String::new(),
            sha256: [0; 32],
        }
    }
}

/// How far looking for an update has got.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Status {
    /// Nothing has been asked.
    #[default]
    Idle,
    Checking,
    /// This is the newest version.
    Newest,
    Found(Release),
    Downloading(Release),
    /// The setup program has been started, and will close Vitrine.
    Installing,
    /// Why not, and the release to try again with, if it got that far.
    Failed(String, Option<Release>),
}

impl Status {
    /// Whether something is under way, so that nothing else should be started.
    pub fn busy(&self) -> bool {
        matches!(self, Self::Checking | Self::Downloading(_) | Self::Installing)
    }

    /// The release on offer.
    pub fn offer(&self) -> Option<&Release> {
        match self {
            Self::Found(release) => Some(release),
            Self::Failed(_, release) => release.as_ref(),
            _ => None,
        }
    }
}

static NEWS: Mutex<Option<Status>> = Mutex::new(None);

/// What the background thread has found since last asked.
pub fn take() -> Option<Status> {
    NEWS.lock().unwrap_or_else(PoisonError::into_inner).take()
}

/// Does `work` away from the windows, telling `window` what it returns, and
/// anything it has to say on the way.
fn away(window: HWND, work: impl FnOnce(&dyn Fn(Status)) -> Status + Send + 'static) {
    let window = window.0 as isize;
    std::thread::spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let tell = |status| {
            *NEWS.lock().unwrap_or_else(PoisonError::into_inner) = Some(status);
            let window = HWND(window as *mut _);
            let _ = unsafe { PostMessageW(Some(window), UPDATE_MESSAGE, WPARAM(0), LPARAM(0)) };
        };
        let status = work(&tell);
        tell(status);
    });
}

/// Looks for a release newer than this one.
pub fn check(window: HWND) {
    away(window, |_| match latest(VERSION) {
        Ok(Some(release)) => Status::Found(release),
        Ok(None) => Status::Newest,
        Err(error) => {
            crate::app::log(&format!("update: {error}"));
            Status::Failed("Could not reach GitHub. Check the connection.".into(), None)
        }
    });
}

/// Downloads `release` and starts its setup program.
pub fn install(window: HWND, release: Release) {
    away(window, move |tell| {
        let started = download(&release, &std::env::temp_dir()).and_then(|setup| run(&setup));
        match started {
            Ok(mut setup) => {
                tell(Status::Installing);
                // Setup closes Vitrine before it installs, so one that ends
                // while this is still running was cancelled or gave up.
                let _ = setup.wait();
                Status::Found(release)
            }
            Err(error) => {
                crate::app::log(&format!("update: {error}"));
                Status::Failed("The update could not be installed.".into(), Some(release))
            }
        }
    });
}

/// The newest release after `current`, if there is one.
fn latest(current: &str) -> Result<Option<Release>> {
    let list = http::get(API, RELEASES, LIST_LIMIT)?;
    newer(&String::from_utf8_lossy(&list), current)
}

/// A version as `1.2.3` or `1.0.0-beta2`, in an order that can be compared.
/// The last part puts a finished release after its betas.
type Version = ([u32; 3], bool, String, u32);

fn version(text: &str) -> Option<Version> {
    let text = text.strip_prefix('v').unwrap_or(text);
    let (numbers, suffix) = match text.split_once('-') {
        Some((numbers, suffix)) => (numbers, Some(suffix)),
        None => (text, None),
    };
    let mut parts = [0; 3];
    for (at, part) in numbers.split('.').enumerate() {
        *parts.get_mut(at)? = part.parse().ok()?;
    }
    let Some(suffix) = suffix else {
        return Some((parts, true, String::new(), 0));
    };
    if !suffix.chars().all(|c| c.is_ascii_alphanumeric() || c == '.') {
        return None;
    }
    // `beta10` comes after `beta9`, which as text it would not.
    let label = suffix.trim_end_matches(|c: char| c.is_ascii_digit());
    let count = suffix[label.len()..].parse().unwrap_or(0);
    Some((parts, false, label.trim_end_matches('.').to_string(), count))
}

/// Picks from GitHub's list the newest release after `current` that can be
/// installed. Betas are offered only to someone already running one.
fn newer(list: &str, current: &str) -> Result<Option<Release>> {
    let list = JsonArray::Parse(&HSTRING::from(list))?;
    let Some(running) = version(current) else { return Ok(None) };
    let finished_only = running.1;
    let mut best: Option<(Version, Release)> = None;
    for at in 0..list.Size()? {
        let entry = list.GetObjectAt(at)?;
        let Ok(tag) = entry.GetNamedString(&HSTRING::from("tag_name")) else { continue };
        let tag = tag.to_string();
        let Some(found) = version(&tag) else { continue };
        if entry.GetNamedBoolean(&HSTRING::from("draft"))? || found <= running {
            continue;
        }
        let beta = !found.1 || entry.GetNamedBoolean(&HSTRING::from("prerelease"))?;
        if (finished_only && beta) || best.as_ref().is_some_and(|(held, _)| *held >= found) {
            continue;
        }
        if let Some(release) = setup(&entry, tag)? {
            best = Some((found, release));
        }
    }
    Ok(best.map(|(_, release)| release))
}

/// The release's setup program, if it has one that can be checked.
fn setup(entry: &JsonObject, tag: String) -> Result<Option<Release>> {
    let assets = entry.GetNamedArray(&HSTRING::from("assets"))?;
    for at in 0..assets.Size()? {
        let asset = assets.GetObjectAt(at)?;
        // Any of these can be missing or null.
        let text = |name: &str| {
            asset.GetNamedString(&HSTRING::from(name)).map(|s| s.to_string()).unwrap_or_default()
        };
        let name = text("name");
        if !name.starts_with("Vitrine-Setup-") || !name.ends_with(".exe") {
            continue;
        }
        let url = text("browser_download_url");
        let path = url.strip_prefix("https://").and_then(|url| url.strip_prefix(SITE));
        let path = path.filter(|path| path.starts_with(DOWNLOADS) && !path.contains(".."));
        let sha256 = text("digest").strip_prefix("sha256:").and_then(hex);
        let (Some(path), Some(sha256)) = (path, sha256) else { continue };
        let version = tag.strip_prefix('v').unwrap_or(&tag);
        // The name of the setup program has the version in full.
        let full = name.trim_start_matches("Vitrine-Setup-").trim_end_matches(".exe");
        let version = if self::version(full) == self::version(version) { full } else { version };
        return Ok(Some(Release {
            version: version.to_string(),
            path: path.to_string(),
            sha256,
            tag,
        }));
    }
    Ok(None)
}

fn hex(text: &str) -> Option<[u8; 32]> {
    let mut bytes = [0; 32];
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    for (at, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[at * 2..at * 2 + 2], 16).ok()?;
    }
    Some(bytes)
}

fn sha256(data: &[u8]) -> Result<[u8; 32]> {
    let mut hash = [0; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut hash).ok()? };
    Ok(hash)
}

/// Fetches the setup program into `folder`, once it has proved to be the file
/// GitHub described.
fn download(release: &Release, folder: &Path) -> Result<PathBuf> {
    let data = http::get(SITE, &release.path, SETUP_LIMIT)?;
    save(release, &data, folder)
}

fn save(release: &Release, data: &[u8], folder: &Path) -> Result<PathBuf> {
    let failed = |why: String| windows::core::Error::new(windows::Win32::Foundation::E_FAIL, why);
    if sha256(data)? != release.sha256 {
        return Err(failed("the download does not match its checksum".into()));
    }
    let path = folder.join(format!("Vitrine-Setup-{}.exe", release.version));
    std::fs::write(&path, data).map_err(|error| failed(error.to_string()))?;
    Ok(path)
}

/// Whether this copy was put here by the setup program.
pub fn installed() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|folder| folder.join("unins000.exe").exists()))
        .unwrap_or(false)
}

/// What the setup program is told. Over an installed copy it asks nothing and
/// starts Vitrine again; otherwise it shows its pages.
fn arguments(installed: bool) -> &'static [&'static str] {
    if installed {
        &["/SILENT", "/SP-", "/NORESTART", "/RELAUNCH=1"]
    } else {
        &[]
    }
}

fn run(setup: &Path) -> Result<Child> {
    Command::new(setup).args(arguments(installed())).spawn().map_err(|error| {
        windows::core::Error::new(windows::Win32::Foundation::E_FAIL, error.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn com() {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    }

    /// SHA-256 of `abc`.
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn entry(tag: &str, draft: bool, digest: &str, url: &str) -> String {
        let version = tag.trim_start_matches('v');
        let prerelease = tag.contains('-');
        format!(
            r#"{{"tag_name":"{tag}","draft":{draft},"prerelease":{prerelease},"assets":[
                {{"name":"Vitrine-Setup-{version}.exe.sha256","digest":null}},
                {{"name":"Vitrine-Setup-{version}.exe","digest":{digest},
                  "browser_download_url":"{url}"}}]}}"#
        )
    }

    fn release(tag: &str) -> String {
        let url = format!("https://github.com{DOWNLOADS}{tag}/setup.exe");
        entry(tag, false, &format!("\"sha256:{ABC}\""), &url)
    }

    fn pick(entries: &[String], current: &str) -> Option<String> {
        let list = format!("[{}]", entries.join(","));
        newer(&list, current).unwrap().map(|release| release.version)
    }

    #[test]
    fn versions_are_ordered_as_released() {
        let order = [
            "1.0.0-alpha1",
            "v1.0-beta2",
            "1.0.0-beta10",
            "1.0.0-rc1",
            "v1.0.0",
            "1.0.1",
            "v1.2",
            "1.10.0",
            "2.0.0-beta1",
        ];
        for pair in order.windows(2) {
            assert!(version(pair[0]).unwrap() < version(pair[1]).unwrap(), "{pair:?}");
        }
        assert_eq!(version("v1.0-beta1"), version("1.0.0-beta1"));
        for odd in ["", "latest", "1.2.3.4", "1.0-../x", "1.x"] {
            assert_eq!(version(odd), None, "{odd}");
        }
        assert!(version(VERSION).is_some());
    }

    #[test]
    fn the_newest_release_after_this_one_is_offered() {
        com();
        let list = [release("v1.0-beta3"), release("v1.0-beta4"), release("v1.0-beta2")];
        assert_eq!(pick(&list, "1.0.0-beta2").as_deref(), Some("1.0-beta4"));
        assert_eq!(pick(&list, "1.0.0-beta4"), None);
        assert_eq!(pick(&list, "1.0.0"), None);
        // A finished version is not moved on to a beta.
        let list = [release("v1.1-beta1"), release("v1.0.1")];
        assert_eq!(pick(&list, "1.0.0").as_deref(), Some("1.0.1"));
        assert_eq!(pick(&list, "1.0.0-beta3").as_deref(), Some("1.1-beta1"));
        assert_eq!(pick(&[], "1.0.0"), None);
    }

    #[test]
    fn what_cannot_be_checked_or_is_from_elsewhere_is_not_offered() {
        com();
        let good = format!("\"sha256:{ABC}\"");
        let url = format!("https://github.com{DOWNLOADS}v2.0/setup.exe");
        for entry in [
            entry("v2.0", true, &good, &url),
            entry("v2.0", false, "null", &url),
            entry("v2.0", false, "\"sha256:abc\"", &url),
            entry("v2.0", false, &good, "https://example.com/setup.exe"),
            entry("v2.0", false, &good, &url.replace("https:", "http:")),
            entry("v2.0", false, &good, &url.replace("github.com", "github.com.example")),
            entry("v2.0", false, &good, &format!("https://github.com{DOWNLOADS}../../x.exe")),
        ] {
            assert_eq!(pick(std::slice::from_ref(&entry), "1.0.0"), None, "{entry}");
        }
        assert_eq!(pick(&[entry("v2.0", false, &good, &url)], "1.0.0").as_deref(), Some("2.0"));
        assert!(newer("{}", "1.0.0").is_err());
    }

    #[test]
    fn only_the_file_github_described_is_saved() {
        let folder = crate::testing::Folder::new();
        let mut release = Release::example("9.9.9");
        release.sha256 = hex(ABC).unwrap();
        assert!(save(&release, b"abd", folder.path()).is_err());
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
        let saved = save(&release, b"abc", folder.path()).unwrap();
        assert_eq!(std::fs::read(saved).unwrap(), b"abc");
    }

    #[test]
    fn an_installed_copy_is_replaced_without_questions() {
        assert!(arguments(true).contains(&"/RELAUNCH=1"));
        assert!(arguments(false).is_empty());
        // Tests run from the build folder, which no setup program filled.
        assert!(!installed());
    }

    #[test]
    fn work_under_way_offers_nothing_new() {
        let release = Release::example("9.9.9");
        assert!(Status::Checking.busy() && Status::Installing.busy());
        assert!(!Status::Newest.busy() && Status::Newest.offer().is_none());
        assert_eq!(Status::Found(release.clone()).offer(), Some(&release));
        let failed = Status::Failed("no".into(), Some(release.clone()));
        assert!(!failed.busy() && failed.offer() == Some(&release));
        assert!(release.page().ends_with("/releases/tag/v9.9.9"));
    }

    #[test]
    #[ignore = "asks api.github.com for the releases"]
    fn read_the_releases() {
        com();
        println!("{:#?}", latest("1.0.0-beta1"));
    }

    /// The setup program is only checked, never run, and goes with the folder.
    #[test]
    #[ignore = "downloads the newest setup program from github.com"]
    fn download_the_setup_program() {
        com();
        let release = latest("1.0.0-beta1").unwrap().expect("a release after beta 1");
        let folder = crate::testing::Folder::new();
        let saved = download(&release, folder.path()).unwrap();
        let data = std::fs::read(&saved).unwrap();
        assert_eq!(sha256(&data).unwrap(), release.sha256);
        let digest: String = release.sha256.iter().map(|byte| format!("{byte:02x}")).collect();
        println!("{} is {} bytes, sha256 {digest}", saved.display(), data.len());
    }
}
