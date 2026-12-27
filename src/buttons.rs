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

#[derive(Clone, Debug, PartialEq)]
pub struct Button {
    pub key: String,
    pub launch: String,
    pub icons: Vec<String>,
    /// Front-most first. Empty for a pin that is not running.
    pub windows: Vec<isize>,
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
pub fn arrange(pins: &[String], open: &[OpenWindow], previous: &[String]) -> Vec<Button> {
    let mut buttons: Vec<Button> = pins
        .iter()
        .map(|pin| Button {
            key: pin.to_lowercase(),
            launch: pin.clone(),
            icons: vec![pin.clone()],
            windows: Vec::new(),
        })
        .collect();
    let pinned = buttons.len();

    for window in open {
        let exe = window.exe.to_lowercase();
        let key = window.key();
        let existing = buttons
            .iter()
            .position(|b| b.key == key || (!exe.is_empty() && b.key == exe))
            .or_else(|| buttons[..pinned].iter().position(|b| stands_for(&b.key, &exe)));
        match existing {
            Some(index) => buttons[index].windows.push(window.id),
            None => buttons.push(Button {
                key,
                launch: window.launch(),
                icons: window.icons(),
                windows: vec![window.id],
            }),
        }
    }

    // Stable: keys not seen before keep their order at the end.
    buttons[pinned..].sort_by_key(|b| {
        previous.iter().position(|key| *key == b.key).unwrap_or(usize::MAX)
    });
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

    #[test]
    fn pins_absorb_their_windows_and_order_is_stable() {
        let pins = vec!["C:\\Windows\\explorer.exe".to_string()];
        let open = [window(1, "C:\\b.exe"), window(2, "c:\\windows\\EXPLORER.EXE"), window(3, "C:\\a.exe")];
        let previous = vec!["c:\\a.exe".to_string(), "c:\\b.exe".to_string()];
        let buttons = arrange(&pins, &open, &previous);
        let windows: Vec<_> = buttons.iter().map(|b| b.windows.clone()).collect();
        assert_eq!(windows, vec![vec![2], vec![3], vec![1]]);
    }

    #[test]
    fn a_system_pin_claims_its_packaged_app_and_nothing_else() {
        let pins = vec!["C:\\Windows\\System32\\notepad.exe".to_string()];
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
    fn clicking_launches_activates_minimises_and_cycles() {
        assert_eq!(click_action(&[], 9), Action::Launch);
        assert_eq!(click_action(&[1], 9), Action::Activate(1));
        assert_eq!(click_action(&[1], 1), Action::Minimize(1));
        assert_eq!(click_action(&[1, 2, 3], 1), Action::Activate(3));
    }
}
