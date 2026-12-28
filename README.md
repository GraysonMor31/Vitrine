# Vitrine

A small glass shell for Windows 11, written in Rust: a dock, a dynamic island,
a taskbar, a Start menu and settings for colors and wallpaper. Fast local file
search is still to come.

## Build (from WSL or Linux)

Set up once. The first line assumes Ubuntu or Debian; use your own package
manager elsewhere. `cargo-xwin` downloads Microsoft's C runtime and Windows SDK,
and using it accepts
[Microsoft's license](https://go.microsoft.com/fwlink/?LinkId=2086102).

```bash
sudo apt install clang lld llvm
rustup target add x86_64-pc-windows-msvc
cargo install --locked cargo-xwin
```

Then:

```bash
cargo xwin build --release --target x86_64-pc-windows-msvc
CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER=/usr/bin/env cargo xwin test --target x86_64-pc-windows-msvc
```

The exe is `target/x86_64-pc-windows-msvc/release/vitrine.exe`. A plain
`cargo build` targets Linux and fails inside `windows-future`.

On Windows with Rust and the Visual Studio C++ tools, `cargo build --release`
and `cargo test` work as usual.

## What it does

- **Dock** along the bottom with your pinned items, magnified on hover.
- **Island** at the top: a clock that opens into date, memory and battery.
- **Taskbar** (off by default): replaces the Windows taskbar and the dock.
- **Start menu**: pinned apps, your own groups and everything installed,
  filtered as you type. Opens from the taskbar.
- Live blur and rounded glass, following Windows' light/dark and accent color
  until you choose your own. Solid when Windows transparency effects are off.
- Hides while something is full-screen.

Right-click any of them for **Settings**, the taskbar switch or quit. Primary
monitor only for now.

## Settings

| Page | What it changes |
| --- | --- |
| Appearance | Theme, glass color, accent color, glass opacity |
| Taskbar and dock | Which bar is used, clock style, taskbar alignment and size, dock icon size and magnification |
| Pinned apps | Add, reorder and remove pins |
| Wallpaper | Pick from a folder, fit, per display, slideshow |

Changes apply at once. Colors are presets or your own, mixed with sliders.
Wallpaper changes are made to Windows' own setting, so they stay after Vitrine
quits.

Everything Vitrine itself remembers is in `%APPDATA%\Vitrine\config.txt`, plain
`key = value` lines that you can still edit by hand; press **Reload** in the
window afterwards. Errors go to `vitrine.log` beside it.

## Taskbar

Turn it on with **Use Vitrine taskbar** in the right-click menu or the settings.

- Start, then pinned and running apps, with quick settings and clock on the
  right. Start opens Vitrine's menu; quick settings and notifications open
  Windows' own.
- Start and the apps sit in the middle, like a Mac, or at the left, like classic
  Windows; the Start menu opens above them either way.
- **Taskbar size** in the settings makes the whole bar smaller or larger.
- Drag an app to move it. Pinned apps move among themselves and keep the order;
  running ones move among themselves until they close.
- Click an app to open it, bring it forward or minimize it. Repeated clicks walk
  through its windows. Middle-click opens another window.
- Right-click a running app and choose **Pin to taskbar**, or a pinned one and
  choose **Unpin from taskbar**.
- **No tray icons yet.** Turn the taskbar off when you need one.
- It sets the Windows taskbar to auto-hide and hides it. Auto-hide applies to
  all monitors, so secondary taskbars will hide themselves too.

Start the .exe from Windows while the taskbar is on: programs launched from a WSL
terminal may be closed along with it.

### Getting the Windows taskbar back

Turning the switch off or quitting restores it. So does a crash or "End task",
through a small second `vitrine.exe` process that watches the first. If both are
killed, the next start restores it, or run this while Vitrine is not running:

```powershell
.\vitrine.exe --restore
```

By hand: Settings, Personalization, Taskbar, Taskbar behaviors, and turn off
automatic hiding. Then restart Explorer or sign out.

## Start menu

Click the grid button on the taskbar. It has a search box, your pinned items in
a grid, your groups as folders, and every installed app (the list Windows' own
"All apps" shows).

- Type to filter by name. Names that start with what you typed come first.
- Click an app, or move with the arrow keys and press Enter. While searching,
  Enter opens the first result.
- Escape, the Start button, or clicking anywhere else closes it.
- It searches app names only: no files, no web.

The Windows key still opens Windows' own Start menu. The list is read when the
menu first opens and re-read each time after that, so new installs show up.

### Moving things

Drag a pinned app, a group, or an app inside a group to where you want it.
Escape during a drag puts it back. Pins can be dragged on the taskbar or dock
too, and the order is the same everywhere. "All apps" stays by name.

### Groups and pins

Right-click an app for its menu:

- **Pin to taskbar** or **Unpin from taskbar**. There is one list of pins, so
  this also changes the menu's Pinned grid and the dock.
- **Groups**, then **New group**: type a name and press Enter. The same submenu
  adds the app to a group you already have, or takes it out of a ticked one.

Click a folder to open it. Its heading, Backspace or Escape goes back.
Right-click a folder to rename or delete it. Deleting a group, or removing its
last app, uninstalls nothing. Grouped apps stay in "All apps" too.

Both are plain lines in the settings, shown in the order they are written, and
you can also edit them by hand:

```text
pin = %USERPROFILE%\Downloads
group = Games | shell:AppsFolder\Valve.Steam
```

## Design

| Choice | Why |
| --- | --- |
| Rust with Microsoft's `windows` crate, nothing else | Small exe, little resident memory |
| No WebView2 or Electron | A web view alone can use most of a 100 MB budget |
| Windows.UI.Composition for blur, tint and clipping | The GPU does the compositing |
| Software (WARP) Direct2D for drawing | Keeps the GPU driver out of the process |

| File | Contents |
| --- | --- |
| `glass.rs`, `draw.rs` | The reusable glass panel and drawing helpers |
| `dock.rs`, `island.rs`, `taskbar.rs`, `start.rs` | The panels |
| `menu.rs`, `settings.rs` | The right-click menu and the settings window |
| `wallpaper.rs`, `dialog.rs` | Windows' wallpaper setting and file pickers |
| `apps.rs` | Reading the installed apps |
| `native.rs` | Hiding and restoring the Windows taskbar |
| `windows_list.rs` | Reading and controlling open windows |
| `app.rs`, `win.rs`, `main.rs` | State, windows, message loop |
| `buttons.rs`, `layout.rs`, `drag.rs`, `search.rs`, `spring.rs`, `config.rs`, `color.rs`, `clock.rs` | Plain logic with unit tests |
| `theme.rs`, `icons.rs` | Colors and shell icons |

Check the memory budget while it runs:

```powershell
Get-Process vitrine | Select-Object Id, @{n='PrivateMB';e={[math]::Round($_.PrivateMemorySize64/1MB,1)}}
```

## Roadmap

1. **Taskbar:** tray icons, window previews, other monitors.
2. **File search.** Read the NTFS master file table once
   (`FSCTL_ENUM_USN_DATA`), then follow the change journal, as Everything does.
   Local names only: no web, no AI. This needs administrator rights, so it
   belongs in a small separate service; the UI stays unprivileged. Non-NTFS
   drives need a folder walk instead.
   - Budget risk: at roughly 35 to 40 bytes per file, a million files is about
     40 MB and three million is past 100 MB. With several large drives you may
     need to choose which to index, or keep part of the index on disk.
3. **Start menu.** File results from the search index, and possibly opening on
   the Win key, which needs a low-level keyboard hook.
4. **Island extras.** Media controls, volume, notifications.
5. **Personalization.** Fonts, sizes and rounding, and wallpapers that move.

## References

Ideas, not code, from [Smooth](https://github.com/fursonek/smooth) (GPL-3.0,
pure Rust, closest to this design) and
[Seelen UI](https://github.com/eythaann/Seelen-UI) (AGPL-3.0, web-view based).
Copying code from either would put this project under that license.
