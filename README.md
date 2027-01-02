# Vitrine

A small glass shell for Windows 11, written in Rust: a dock, a dynamic island,
a taskbar, a Start menu and settings for colors and wallpaper.
Fast local file search is still to come.

## Install

Download `Vitrine-Setup-<version>.exe` from the
[releases page](https://github.com/GraysonMor31/Vitrine/releases) and run it. It needs Windows 11, installs for your account only and asks for no
administrator rights. You can have it start Vitrine when you sign in.

The installer is not code-signed, so Windows SmartScreen may warn about it:
choose **More info**, then **Run anyway**. Each release carries a `.sha256` file
to compare with `Get-FileHash`.

To upgrade, run the newer installer; it closes the running copy first. Uninstall
from Settings, Apps, Installed apps. That restores the Windows taskbar and keeps
your settings, to-dos and notes in `%APPDATA%\Vitrine`.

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

### Tests

Most tests are plain logic. The ones for the panels build real windows, which
stay hidden, so they need a Windows desktop. None of them touches your taskbar,
settings, clipboard or network. Tests marked `ignored` read the live machine; run
them with `-- --ignored --nocapture`.

### The installer

It is built with [Inno Setup 6](https://jrsoftware.org/isinfo.php), on Windows,
after a release build made with `--target x86_64-pc-windows-msvc`:

```powershell
& "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" /DAppVersion=1.0.1 installer\vitrine.iss
```

The setup program lands in `dist\`.

### Releasing

GitHub Actions checks, tests and builds every pull request and every push to
`main`, and installs and uninstalls the result on the runner. To publish a
release:

1. Set the version in `Cargo.toml`, build once so that `Cargo.lock` follows, and
   merge both.
2. Tag that commit `v` plus the version, such as `v1.2.0`, and push the tag. A
   patch number of zero may be left out: `1.0.0-beta1` can be tagged
   `v1.0-beta1`.

The release workflow runs the same tests, then attaches the installer and its
checksum to a new GitHub release. The update button relies on the tag being the
version and the installer keeping its `Vitrine-Setup-` name. A version with a suffix, such as `-beta1`, is
marked as a pre-release.

## What it does

- **Dock** along the bottom with your pinned items, magnified on hover.
- **Island** at the top: a clock that opens into the date (and battery on a
  laptop), and into tabs for weather, to-dos, notes and a focus timer.
- **Taskbar** (off by default): replaces the Windows taskbar and the dock.
- **Start menu**: pinned apps, your own groups and everything installed,
  filtered as you type. Opens from the taskbar.
- **System figures and a media player** on the taskbar or dock, and the player
  in the island.
- Live blur and rounded glass, following Windows' light/dark and accent color
  until you choose your own. Solid when Windows transparency effects are off.
- A highlight that glides to what you point at, with a soft light under the
  pointer. Panels slide in, unless Windows' animation effects are off.
- Hides while something is full-screen.

Right-click the island, the dock, or anywhere on the taskbar but an app for
**Settings**, the taskbar switch or quit. Primary monitor only for now.

## Settings

| Page | What it changes |
| --- | --- |
| Appearance | Theme, glass color, accent color, glass opacity |
| Taskbar | Which bar is used, clock style, taskbar alignment and size, the figures and player |
| Island and dock | The island's tabs, dock icon size and magnification |
| Pinned apps | Add, reorder and remove pins |
| Wallpaper | Pick from a folder, fit, per display, slideshow |
| Updates | Check for a newer release and install it |

Changes apply at once. Colors are presets or your own, mixed with sliders.
Wallpaper changes are made to Windows' own setting, so they stay after Vitrine
quits.

Everything Vitrine itself remembers is in `%APPDATA%\Vitrine\config.txt`, plain
`key = value` lines that you can still edit by hand; press **Reload** in the
window afterwards. Errors go to `vitrine.log` beside it.

## Taskbar

Turn it on with **Use Vitrine taskbar** in the right-click menu or the settings.

- The bar is in separate pieces of glass: the apps, the system corner
  (background apps, network and sound, and the clock) on the right, and the
  player and figures on their own. Start opens Vitrine's menu; the clock opens
  Windows' notifications.
- **Drag a piece to move it** past the others. What is before the apps gathers
  at the left and what is after them at the right. Take the apps' piece by the
  Start button, and the others anywhere. **Reset section order**, on the bar's
  right-click menu, puts them back.
- Start and the apps sit in the middle, like a Mac, or at the left, like classic
  Windows; the Start menu opens above them either way. With the apps in the
  middle, the player and figures sit on the left until you move them.
- **Taskbar size** in the settings makes the whole bar smaller or larger.
- Drag an app to move it. Pinned apps move among themselves and keep the order;
  running ones move among themselves until they close.
- Click an app to open it, bring it forward or minimize it. Repeated clicks walk
  through its windows. Middle-click opens another window.
- Right-click an app for **New window**, **Pin to taskbar** or **Unpin from
  taskbar**, **Close all windows** and **End task**. End task stops the app at
  once, as Task Manager does, so anything unsaved is lost. It is not offered for
  Explorer.
- It sets the Windows taskbar to auto-hide and hides it. Auto-hide applies to
  all monitors, so secondary taskbars will hide themselves too.

Start the .exe from Windows while the taskbar is on: programs launched from a WSL
terminal may be closed along with it.

### Background apps

The arrow on the right shows the icons of programs running in the background, as
Windows' hidden tray icons do. Click, double-click or right-click one as you
would there.

While the taskbar is on, Vitrine receives those icons in Explorer's place and
passes every one on, so Windows still has them all when you turn it off. A
program that does not answer Windows' request to add its icon again shows up
once it next changes it, or after it restarts.

### Network and sound

Click the network and volume symbols.

- **Volume**: drag or scroll the slider; click the speaker to mute.
- **Sound** (the arrow beside the slider): choose the output device, set each
  app's volume in the mixer, and turn **Windows Sonic for Headphones** on or off
  under **Spatial sound**, which is listed for devices that support it. Should
  Windows refuse the change, the panel links to Sound settings.
- **Wi-Fi**, **Bluetooth** and **Microphone** buttons turn each on or off. Each
  is there only if the computer has one.
- The top line says whether you are on Ethernet or Wi-Fi. Click it for wireless
  networks: saved ones connect at once, and new ones open Windows' own page,
  which asks for the password. Windows lists networks only when location access
  is on.
- The gear opens Windows' own: quick settings from the first page, and the
  Network or Sound settings from theirs.

Windows publishes no way to change the output device, so this uses the same
unpublished interface as other sound switchers; an update could break it.

### Getting the Windows taskbar back

Turning the switch off or quitting restores it. So does a crash or "End task",
through a small second `vitrine.exe` process that watches the first. If both are
killed, the next start restores it, or run this while Vitrine is not running:

```powershell
.\vitrine.exe --restore
```

`.\vitrine.exe --quit` closes the running copy as its own Quit does, which is
what the installer uses.

By hand: Settings, Personalization, Taskbar, Taskbar behaviors, and turn off
automatic hiding. Then restart Explorer or sign out.

## Start menu

Click the grid button on the taskbar, or tap the Windows key. It has a search
box, your pinned items in a grid, your groups as folders, and every installed
app (the list Windows' own "All apps" shows).

- Type to filter by name. Names that start with what you typed come first.
- Click an app, or move with the arrow keys and press Enter. While searching,
  Enter opens the first result.
- Escape, the Start button, or clicking anywhere else closes it.
- It searches app names only: no files, no web.

The list is read when the menu first opens and re-read each time after that, so
new installs show up.

Only a tap of the Windows key by itself is taken; Win+E, Win+R and the other
shortcuts work as before. To do this Vitrine watches the keyboard for as long as
its taskbar is on, and keeps nothing that is typed. Windows' own Start menu
still opens:

- on Ctrl+Esc,
- over a full-screen program,
- while a program run as administrator has the keyboard, which Windows does not
  let Vitrine see,
- and while Vitrine's taskbar is off.

### Moving things

Drag a pinned app, a group, or an app inside a group to where you want it.
Escape during a drag puts it back. Pins can be dragged on the taskbar or dock
too, and the order is the same everywhere. "All apps" stays by name.

### Groups and pins

Right-click an app for its menu:

- **Run as administrator**, after Windows' own permission prompt.
- **Uninstall**, which hands over to Windows as its Start menu would. Both are
  listed only where Windows offers them for that app.
- **Pin to taskbar** or **Unpin from taskbar**. There is one list of pins, so
  this also changes the menu's Pinned grid and the dock.
- **Groups**, then **New group**: type a name and press Enter. The same submenu
  adds the app to a group you already have, or takes it out of a ticked one.

Click a folder to open it. Its heading, Backspace or Escape goes back.
Right-click a folder to rename or delete it. Deleting a group, or removing its
last app, uninstalls nothing. Grouped apps stay in "All apps" too.

**Pin to taskbar** on a folder's menu gives the group a button of its own,
showing its first four apps. Click it for a panel of them: click one to open it,
or to bring it forward if it is running (marked with a line). The button drags
among the other pins. Pinned groups are on the taskbar only, not the dock.

Both are plain lines in the settings, shown in the order they are written, and
you can also edit them by hand:

```text
pin = %USERPROFILE%\Downloads
pin = group:Games
group = Games | shell:AppsFolder\Valve.Steam
taskbar_order = system, apps, media, stats
```

## Figures and player

Both sit on whichever bar is on: the taskbar, or the dock while the taskbar is
off. The player is in the island too: its cover shows in the pill, and the card
you get by pointing at the clock has the title and buttons. Each has a switch in
the settings.

- **CPU, GPU, RAM, VRAM** and network speed down and up, read once a second.
  Click them for Task Manager. GPU is the busiest part of the busiest card, as
  Task Manager counts it; network is the real adapters added together.
- **Player**: appears while something is playing or paused, with its cover,
  title, artist and previous, play or pause, and next. It works with whatever
  reports to Windows' own media controls, which includes Spotify, Apple Music
  and the common browsers. Click the cover or title to bring the player forward.
  With several players, it follows the one Windows considers current.
- A bar too narrow for both keeps the figures and drops the player.

## Island tabs

Point at the clock at the top and the island opens into a card with four tabs
under it. Click one and the island grows into it; click elsewhere or press
Escape to close. The settings can turn the tabs off.

- **Weather**: today and the next four days. Type your city the first time; add
  a state or country after a comma if the wrong one is found.
- **To-do**: type a task and press Enter. Click a task to tick it off.
- **Notes**: one page of plain text, saved as you type.
- **Focus**: a timer of 15, 25 or 50 minutes with breaks between. It chimes and
  opens when a stretch ends, and the island shows the time left while it runs.
  It does not carry over if Vitrine quits.

Tasks and notes are kept in `todos.txt` and `notes.txt` in
`%APPDATA%\Vitrine`.

### Updates

**Check for updates** on the settings' Updates page looks at this project's
releases. **Update** downloads that release's setup program, checks it against
the SHA-256 GitHub gives for it, and runs it. An installed copy is replaced and
started again without questions; any other copy shows the setup pages, which
install Vitrine for your account. Betas are offered only while you run one.

### What leaves your computer

Only the weather tab and the update check use the network. The update check
asks GitHub for the list of releases, and only when you press its button.

The weather tab does so only once you have typed a city. It
sends that name to [Open-Meteo](https://open-meteo.com) to find the place, then
the place's coordinates to get the forecast, again after 15 minutes if the tab
is opened. No account or key. Open-Meteo's free service is for non-commercial
use.

## Design

| Choice | Why |
| --- | --- |
| Rust with Microsoft's `windows` crate, nothing else | Small exe, little resident memory |
| No WebView2 or Electron | A web view alone can use most of a 100 MB budget |
| Windows.UI.Composition for blur, tint and clipping | The GPU does the compositing |
| Software (WARP) Direct2D for drawing | Keeps the GPU driver out of the process |

| File | Contents |
| --- | --- |
| `glass.rs`, `effect.rs`, `draw.rs` | The reusable glass panel, its backdrop effect and drawing helpers |
| `frames.rs` | Pacing animations by the screen's frames |
| `dock.rs`, `island.rs`, `taskbar.rs`, `start.rs` | The panels |
| `folder.rs` | A pinned group's panel |
| `menu.rs`, `settings.rs` | The right-click menu and the settings window |
| `feed.rs`, `stats.rs`, `media.rs` | Reading the figures and what is playing, on a background thread |
| `widgets.rs` | Drawing them on the bars |
| `tools.rs`, `textbox.rs`, `clipboard.rs`, `weather.rs` | The island's tabs |
| `wallpaper.rs`, `dialog.rs` | Windows' wallpaper setting and file pickers |
| `apps.rs` | Reading the installed apps |
| `update.rs`, `http.rs` | Finding and installing newer releases, and fetching over HTTPS |
| `native.rs` | Hiding and restoring the Windows taskbar |
| `windows_list.rs` | Reading and controlling open windows |
| `tray.rs`, `overflow.rs` | Background apps' icons and their panel |
| `winkey.rs` | Opening the Start menu on a tap of the Windows key |
| `quick.rs`, `flyout.rs` | The network and sound panel |
| `sound.rs`, `network.rs`, `radios.rs` | Audio devices, the connection, Wi-Fi and Bluetooth |
| `app.rs`, `win.rs`, `main.rs` | State, windows, message loop |
| `buttons.rs`, `layout.rs`, `drag.rs`, `search.rs`, `spring.rs`, `config.rs`, `color.rs`, `clock.rs`, `edit.rs`, `todo.rs`, `focus.rs` | Plain logic with unit tests |
| `theme.rs`, `icons.rs` | Colors and shell icons |

Check the memory budget while it runs:

```powershell
Get-Process vitrine | Select-Object Id, @{n='PrivateMB';e={[math]::Round($_.PrivateMemorySize64/1MB,1)}}
```

## Roadmap

1. **Taskbar:** window previews, other monitors.
2. **File search.** Read the NTFS master file table once
   (`FSCTL_ENUM_USN_DATA`), then follow the change journal, as Everything does.
   Local names only: no web, no AI. This needs administrator rights, so it
   belongs in a small separate service; the UI stays unprivileged. Non-NTFS
   drives need a folder walk instead.
   - Budget risk: at roughly 35 to 40 bytes per file, a million files is about
     40 MB and three million is past 100 MB. With several large drives you may
     need to choose which to index, or keep part of the index on disk.
3. **Start menu.** File results from the search index.
4. **Island extras.** Notifications.
5. **Personalization.** Fonts, sizes and rounding, and wallpapers that move.

## References

Ideas, not code, from [Smooth](https://github.com/fursonek/smooth) (GPL-3.0,
pure Rust, closest to this design) and
[Seelen UI](https://github.com/eythaann/Seelen-UI) (AGPL-3.0, web-view based).
Copying code from either would put this project under that license.
