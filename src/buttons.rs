//! Which buttons the taskbar shows, and what clicking one does. No Windows calls.

/// A window that belongs on the taskbar. Handles are kept as plain integers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OpenWindow {
    pub id: isize,
    /// Full path of the program, or empty when Windows would not say.
    pub exe: String,
    /// The application id, which Store apps and some others set.
    pub app_id: Option<String>,
}

impl OpenWindow {
    /// Windows with the same key share a button.
    fn key(&self) -> String {
        match &self.app_id {
            Some(id) => id.to_lowercase(),
            None if self.exe.is_empty() => format!("window:{}", self.id),
            None => self.exe.to_lowercase(),
        }
    }

    /// What to open for another instance.
    fn launch(&self) -> String {
        match &self.app_id {
            // Store apps are all hosted by one process, so its path is useless.
            Some(id) if self.exe.to_lowercase().ends_with("applicationframehost.exe") => {
                format!("shell:AppsFolder\\{id}")
            }
            _ => self.exe.clone(),
        }
    }

    /// Places to look for an icon, best first.
    fn icons(&self) -> Vec<String> {
        let by_id = self.app_id.iter().map(|id| format!("shell:AppsFolder\\{id}"));
        by_id.chain((!self.exe.is_empty()).then(|| self.exe.clone())).collect()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pin {
    pub path: String,
    /// The program an installed app's shortcut starts, to claim its windows.
    pub exe: Option<String>,
    /// The apps of a pinned group. Empty for any other pin.
    pub members: Vec<Pin>,
}

impl Pin {
    /// Lower-case id, for a pin of an installed app.
    fn app_id(&self) -> Option<String> {
        self.path.to_lowercase().strip_prefix("shell:appsfolder\\").map(str::to_string)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Button {
    pub key: String,
    pub launch: String,
    pub icons: Vec<String>,
    /// Front-most first. Empty for a pin that is not running.
    pub windows: Vec<isize>,
    /// The pinned path, for a pinned button.
    pub pin: Option<String>,
    /// The application id of an unpinned button's window.
    pub app_id: Option<String>,
    /// The apps of a pinned group, whose button holds all their windows.
    pub members: Vec<Pin>,
}

/// Windows 11 turned Notepad, Paint and others into packaged apps: the program
/// in the Windows folder only starts the real one, installed elsewhere under
/// the same file name. Both paths are lower-case.
fn stands_for(pin: &str, exe: &str) -> bool {
    let name = |path: &str| path.rsplit('\\').next().map(str::to_string);
    pin.contains(":\\windows\\") && exe.contains("\\windowsapps\\") && name(pin) == name(exe)
}

/// Pins first, in settings order, then other running apps. `previous` is the
/// last order of keys, so buttons do not jump around as focus changes.
pub fn arrange(pins: &[Pin], open: &[OpenWindow], previous: &[String]) -> Vec<Button> {
    let mut buttons: Vec<Button> = pins
        .iter()
        .map(|pin| Button {
            key: pin.path.to_lowercase(),
            launch: pin.path.clone(),
            icons: vec![pin.path.clone()],
            windows: Vec::new(),
            pin: Some(pin.path.clone()),
            app_id: None,
            members: pin.members.clone(),
        })
        .collect();
    let pinned = buttons.len();

    for window in open {
        let exe = window.exe.to_lowercase();
        let key = window.key();
        let runs = |pin: &Pin| pin.exe.as_ref().is_some_and(|p| p.to_lowercase() == exe);
        // By identity first, so that a pinned web app keeps its windows from a
        // pinned browser.
        let existing = pins
            .iter()
            .position(|pin| pin.app_id().is_some_and(|id| id == key))
            .or_else(|| buttons.iter().position(|b| b.key == key))
            .or_else(|| {
                let by_program = || {
                    buttons.iter().position(|b| b.key == exe).or_else(|| pins.iter().position(runs))
                };
                (!exe.is_empty()).then(by_program).flatten()
            })
            .or_else(|| buttons[..pinned].iter().position(|b| stands_for(&b.key, &exe)));
        match existing {
            Some(index) => buttons[index].windows.push(window.id),
            None => buttons.push(Button {
                key,
                launch: window.launch(),
                icons: window.icons(),
                windows: vec![window.id],
                pin: None,
                app_id: window.app_id.clone(),
                members: Vec::new(),
            }),
        }
    }

    // Stable: keys not seen before keep their order at the end.
    buttons[pinned..].sort_by_key(|b| {
        previous.iter().position(|key| *key == b.key).unwrap_or(usize::MAX)
    });
    // A group's members find their windows as pins of their own would.
    for button in buttons[..pinned].iter_mut().filter(|b| !b.members.is_empty()) {
        let held = arrange(&button.members, open, &[]);
        let held = held.into_iter().take(button.members.len());
        button.windows = held.flat_map(|member| member.windows).collect();
    }
    buttons
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Launch,
    Activate(isize),
    Minimize(isize),
}

/// A click opens the app, brings it forward, or minimises it if it is already
/// in front. With several windows, repeated clicks walk through them.
pub fn click_action(windows: &[isize], foreground: isize) -> Action {
    let Some(&front) = windows.first() else {
        return Action::Launch;
    };
    match windows.iter().position(|&w| w == foreground) {
        None => Action::Activate(front),
        Some(_) if windows.len() == 1 => Action::Minimize(front),
        Some(_) => Action::Activate(windows[windows.len() - 1]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: isize, exe: &str) -> OpenWindow {
        OpenWindow { id, exe: exe.to_string(), app_id: None }
    }

    fn pin(path: &str) -> Pin {
        Pin { path: path.to_string(), exe: None, members: Vec::new() }
    }

    #[test]
    fn a_pinned_app_claims_its_windows_by_id_or_program() {
        let pins = [
            Pin { exe: Some("C:\\Chrome\\chrome.exe".to_string()), ..pin("shell:AppsFolder\\Chrome") },
            pin("shell:AppsFolder\\Mail_1!App"),
        ];
        let open = [
            window(1, "c:\\chrome\\CHROME.EXE"),
            OpenWindow { app_id: Some("mail_1!app".to_string()), ..window(2, "C:\\host.exe") },
            window(3, "C:\\other\\chrome.exe"),
        ];
        let buttons = arrange(&pins, &open, &[]);
        let windows: Vec<_> = buttons.iter().map(|b| b.windows.clone()).collect();
        assert_eq!(windows, vec![vec![1], vec![2], vec![3]]);
        assert_eq!(buttons[0].pin.as_deref(), Some("shell:AppsFolder\\Chrome"));
        assert_eq!(buttons[2].pin, None);
    }

    #[test]
    fn pins_absorb_their_windows_and_order_is_stable() {
        let pins = vec![pin("C:\\Windows\\explorer.exe")];
        let open = [window(1, "C:\\b.exe"), window(2, "c:\\windows\\EXPLORER.EXE"), window(3, "C:\\a.exe")];
        let previous = vec!["c:\\a.exe".to_string(), "c:\\b.exe".to_string()];
        let buttons = arrange(&pins, &open, &previous);
        let windows: Vec<_> = buttons.iter().map(|b| b.windows.clone()).collect();
        assert_eq!(windows, vec![vec![2], vec![3], vec![1]]);
    }

    #[test]
    fn a_system_pin_claims_its_packaged_app_and_nothing_else() {
        let pins = vec![pin("C:\\Windows\\System32\\notepad.exe")];
        let packaged = OpenWindow {
            app_id: Some("Microsoft.WindowsNotepad_8wekyb3d8bbwe!App".to_string()),
            ..window(1, "C:\\Program Files\\WindowsApps\\Notepad_11\\Notepad\\Notepad.exe")
        };
        let namesake = window(2, "D:\\tools\\notepad.exe");
        let buttons = arrange(&pins, &[packaged, namesake], &[]);
        assert_eq!(buttons.len(), 2);
        assert_eq!(buttons[0].windows, vec![1]);
    }

    #[test]
    fn store_apps_are_separated_by_app_id() {
        let host = "C:\\Windows\\System32\\ApplicationFrameHost.exe";
        let app = |id: isize, name: &str| OpenWindow {
            app_id: Some(name.to_string()),
            ..window(id, host)
        };
        let buttons = arrange(&[], &[app(1, "Calc!App"), app(2, "Photos!App"), app(3, "Calc!App")], &[]);
        assert_eq!(buttons.len(), 2);
        assert_eq!(buttons[0].windows, vec![1, 3]);
        assert_eq!(buttons[0].launch, "shell:AppsFolder\\Calc!App");
    }

    #[test]
    fn a_group_holds_the_windows_of_its_members() {
        let group = Pin { members: vec![pin("C:\\a.exe"), pin("C:\\b.exe")], ..pin("group:Work") };
        let open = [window(1, "C:\\b.exe"), window(2, "C:\\c.exe")];
        let buttons = arrange(&[group], &open, &[]);
        assert_eq!(buttons[0].windows, vec![1]);
        // The running app keeps a button of its own, to switch by.
        let windows: Vec<_> = buttons[1..].iter().map(|b| b.windows.clone()).collect();
        assert_eq!(windows, vec![vec![1], vec![2]]);
    }

    #[test]
    fn clicking_launches_activates_minimises_and_cycles() {
        assert_eq!(click_action(&[], 9), Action::Launch);
        assert_eq!(click_action(&[1], 9), Action::Activate(1));
        assert_eq!(click_action(&[1], 1), Action::Minimize(1));
        assert_eq!(click_action(&[1, 2, 3], 1), Action::Activate(3));
    }
}
