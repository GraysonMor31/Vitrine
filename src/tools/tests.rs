use windows::Win32::UI::Input::KeyboardAndMouse::{VK_END, VK_ESCAPE, VK_HOME};

use super::*;
use crate::config::Setting;
use crate::focus::Phase;
use crate::testing::{self, Folder};
use crate::weather::Day;

/// The tabs where the island would have them at 96 DPI, over `folder`.
fn tools_with(folder: &Folder, config: &Config) -> Tools {
    let mut tools = Tools::new(HWND::default(), folder.path().to_path_buf());
    tools.configure(config);
    tools.place(Bounds { x: 0.0, y: 0.0, w: OPEN.0, h: OPEN.1 }, 1.0);
    tools
}

fn tools(folder: &Folder) -> Tools {
    tools_with(folder, &Config::default())
}

/// The middle of the first control that does `act`.
fn spot(tools: &Tools, act: Act) -> (f32, f32) {
    let control = tools.controls().into_iter().find(|c| c.act == Some(act));
    let area = control.expect("a control for it").area;
    (area.x + area.w / 2.0, area.y + area.h / 2.0)
}

fn click(tools: &mut Tools, act: Act) -> Option<Setting> {
    let (x, y) = spot(tools, act);
    tools.release(x, y)
}

fn type_in(tools: &mut Tools, words: &str) -> Option<Setting> {
    let mut save = None;
    for unit in words.encode_utf16() {
        save = tools.character(unit).or(save);
    }
    save
}

fn kept(folder: &Folder, name: &str) -> String {
    std::fs::read_to_string(folder.path().join(name)).unwrap_or_default()
}

fn report() -> Report {
    Report {
        place: "Lima".into(),
        temperature: 21.4,
        feels: 20.6,
        code: 2,
        day: true,
        days: vec![Day { name: "Mon", code: 2, high: 23.0, low: 17.0 }],
    }
}

#[test]
fn pointing_shows_the_tabs_and_clicking_opens_and_closes_them() {
    let folder = Folder::new();
    let mut tools = tools(&folder);
    assert!(tools.view() == View::Clock && tools.controls().is_empty());

    tools.point(true);
    assert!(tools.view() == View::Card);
    assert_eq!(tools.controls().len(), TABS.len());

    click(&mut tools, Act::Show(Tab::Tasks));
    assert!(tools.view() == View::Open);
    // An open tab stays when the pointer leaves.
    tools.point(false);
    assert!(tools.view() == View::Open);

    click(&mut tools, Act::Show(Tab::Tasks));
    assert!(tools.view() == View::Card);
    click(&mut tools, Act::Show(Tab::Notes));
    click(&mut tools, Act::Close);
    assert!(tools.view() == View::Clock);
}

#[test]
fn switching_the_tabs_off_closes_them() {
    let folder = Folder::new();
    let mut tools = tools(&folder);
    tools.open(Tab::Focus);
    tools.configure(&Config { island_tabs: false, ..Config::default() });
    assert!(!tools.enabled() && tools.view() == View::Clock);
    tools.point(true);
    assert!(tools.controls().is_empty());
}

#[test]
fn tasks_are_added_ticked_and_removed_and_kept() {
    let folder = Folder::new();
    let mut tools = tools(&folder);
    tools.open(Tab::Tasks);

    type_in(&mut tools, "milk\r eggs \r   \r");
    assert_eq!(kept(&folder, "todos.txt"), "[ ] milk\n[ ] eggs\n");
    // Adding asks for the end of the list; painting, not done here, would
    // bring that back within it.
    tools.scroll = 0.0;

    click(&mut tools, Act::Check(0));
    assert_eq!(kept(&folder, "todos.txt"), "[x] milk\n[ ] eggs\n");
    click(&mut tools, Act::ClearDone);
    assert_eq!(kept(&folder, "todos.txt"), "[ ] eggs\n");
    click(&mut tools, Act::Remove(0));
    assert_eq!(kept(&folder, "todos.txt"), "");
}

#[test]
fn what_was_kept_is_read_back() {
    let folder = Folder::new();
    folder.file("todos.txt", "[x] done\n[ ] not yet\n");
    folder.file("notes.txt", "one\r\ntwo");
    let tools = tools(&folder);
    assert_eq!(tools.tasks.len(), 2);
    assert_eq!(tools.notes.text(), "one\ntwo");
}

#[test]
fn notes_are_written_after_a_pause_and_on_closing() {
    let folder = Folder::new();
    let mut tools = tools(&folder);
    tools.open(Tab::Notes);

    type_in(&mut tools, "a\rbc\u{8}");
    assert_eq!(kept(&folder, "notes.txt"), "");
    assert!(!tools.timer(SAVE_TIMER));
    assert_eq!(kept(&folder, "notes.txt"), "a\nb");

    type_in(&mut tools, " more words\u{7f}");
    assert!(tools.key(VK_ESCAPE));
    assert!(tools.view() == View::Clock);
    assert_eq!(kept(&folder, "notes.txt"), "a\nb more ");
}

#[test]
fn other_control_characters_are_ignored() {
    let folder = Folder::new();
    let mut tools = tools(&folder);
    tools.open(Tab::Notes);
    type_in(&mut tools, "\u{1}\u{9}\u{1b}x");
    assert_eq!(tools.notes.text(), "x");
}

#[test]
fn a_file_that_cannot_be_read_is_never_written_over() {
    let folder = Folder::new();
    // A folder by that name cannot be read as a file.
    std::fs::create_dir(folder.path().join("todos.txt")).unwrap();
    std::fs::create_dir(folder.path().join("notes.txt")).unwrap();
    let mut tools = tools(&folder);
    assert!(!tools.tasks_kept && !tools.notes_kept);

    tools.open(Tab::Tasks);
    type_in(&mut tools, "lost\r");
    tools.open(Tab::Notes);
    type_in(&mut tools, "lost");
    tools.flush();
    assert!(folder.path().join("todos.txt").is_dir());
    assert!(folder.path().join("notes.txt").is_dir());
}

#[test]
fn the_focus_timer_is_started_and_set() {
    let folder = Folder::new();
    let mut tools = tools(&folder);
    tools.open(Tab::Focus);
    assert_eq!(tools.countdown(), None);

    click(&mut tools, Act::Start);
    assert_eq!(tools.countdown().as_deref(), Some("25:00"));
    click(&mut tools, Act::Reset);
    assert_eq!(tools.countdown(), None);
    click(&mut tools, Act::Start);
    click(&mut tools, Act::Skip);
    assert!(tools.focus.phase == Phase::Break && tools.countdown().is_none());

    assert_eq!(click(&mut tools, Act::Work(50)), Some(Setting::FocusMinutes(50)));
    assert_eq!(click(&mut tools, Act::Rest(10)), Some(Setting::BreakMinutes(10)));
    assert_eq!((tools.focus.work_minutes, tools.focus.break_minutes), (50, 10));
}

#[test]
fn a_city_is_asked_for_and_saved() {
    let folder = Folder::new();
    let mut tools = tools(&folder);
    tools.open(Tab::Weather);
    assert!(tools.typing == Some(Field::City));
    assert_eq!(type_in(&mut tools, "  \r"), None);
    assert_eq!(type_in(&mut tools, "Lima\r"), Some(Setting::WeatherCity("Lima".into())));
    assert!(tools.typing.is_none() && !tools.fetching);
}

#[test]
fn a_forecast_offers_the_other_unit_and_a_change_of_city() {
    let folder = Folder::new();
    let config = Config {
        weather_city: "Lima".into(),
        weather_units: Units::Celsius,
        ..Config::default()
    };
    let mut tools = tools_with(&folder, &config);
    // Just asked, so opening the tab does not go to the network.
    tools.tried = Some(Instant::now());
    tools.report = Some(report());
    tools.open(Tab::Weather);
    assert!(!tools.fetching);

    let other = Some(Setting::WeatherUnits(Units::Fahrenheit));
    assert_eq!(click(&mut tools, Act::Units), other);
    click(&mut tools, Act::ChangeCity);
    assert_eq!(tools.new_city.selected(), "Lima");
    // Escape gives up on the change without closing the tab.
    assert!(tools.key(VK_ESCAPE));
    assert!(!tools.changing_city && tools.view() == View::Open);
}

#[test]
fn a_forecast_for_another_city_is_not_shown() {
    let folder = Folder::new();
    let config = Config {
        weather_city: "Lima".into(),
        weather_units: Units::Celsius,
        ..Config::default()
    };
    let mut tools = tools_with(&folder, &config);
    assert!(!tools.weather_arrived());

    let arrive = |tools: &Tools, city: &str, answer| {
        *tools.inbox.lock().unwrap() = Some(((city.to_string(), false), answer));
    };
    arrive(&tools, "Quito", Ok(report()));
    assert!(tools.weather_arrived() && tools.report.is_none());
    arrive(&tools, "Lima", Ok(report()));
    assert!(tools.weather_arrived() && tools.report == Some(report()));
    arrive(&tools, "Lima", Err("no network".into()));
    assert!(tools.weather_arrived());
    // The last forecast stays, with the reason it was not renewed.
    assert!(tools.report.is_some() && tools.trouble.as_deref() == Some("no network"));

    // Another city forgets what was known.
    tools.configure(&Config { weather_city: "Quito".into(), ..config });
    assert!(tools.report.is_none() && tools.trouble.is_none() && tools.tried.is_none());
}

#[test]
fn losing_the_keyboard_closes_an_open_tab_only() {
    let folder = Folder::new();
    // A window that certainly does not have the keyboard.
    let mut tools = Tools::new(HWND(std::ptr::dangling_mut()), folder.path().to_path_buf());
    tools.configure(&Config::default());
    assert!(!tools.dismiss());
    tools.open(Tab::Notes);
    assert!(tools.dismiss() && tools.view() == View::Clock);
}

#[test]
fn the_wheel_stops_at_both_ends() {
    let folder = Folder::new();
    let mut tools = tools(&folder);
    tools.max_scroll = 100.0;
    assert!(tools.wheel(-1.0));
    assert_eq!(tools.scroll, 48.0);
    assert!(tools.wheel(-10.0) && tools.scroll == 100.0);
    assert!(tools.wheel(10.0) && tools.scroll == 0.0);
    assert!(!tools.wheel(1.0));
}

#[test]
fn only_a_new_hover_asks_for_a_repaint() {
    let folder = Folder::new();
    let mut tools = tools(&folder);
    tools.open(Tab::Focus);
    let (x, y) = spot(&tools, Act::Start);
    assert!(tools.pointer_moved(x, y));
    assert!(!tools.pointer_moved(x + 1.0, y));
    assert!(tools.pointer_moved(0.0, 0.0));
}

#[test]
fn every_tab_paints_and_a_click_places_the_caret() {
    let folder = Folder::new();
    folder.file("todos.txt", "[x] done\n[ ] not yet\n");
    folder.file("notes.txt", "hello");
    let renderer = testing::renderer();
    let theme = crate::theme::current(&Config::default());
    let canvas = testing::canvas(&renderer.wic, 340, 478);

    let mut tools = tools(&folder);
    tools.report = Some(report());
    tools.point(true);
    tools.draw(&theme, renderer, |paint| paint(&canvas)).unwrap();
    for tab in [Tab::Tasks, Tab::Focus, Tab::Weather, Tab::Notes] {
        tools.open(tab);
        tools.draw(&theme, renderer, |paint| paint(&canvas)).unwrap();
    }

    // Before the first letter of the notes.
    let field = tools.controls().into_iter().find(|c| c.act == Some(Act::Type(Field::Notes)));
    let area = field.unwrap().area;
    assert!(tools.press(area.x + PAD, area.y + PAD + 4.0));
    assert_eq!(tools.notes.caret(), 0);
    tools.pointer_moved(area.x + area.w - 1.0, area.y + PAD + 4.0);
    assert_eq!(tools.notes.selected(), "hello");
    assert_eq!(tools.release(area.x, area.y), None);
    assert!(!tools.selecting);

    assert!(tools.key(VK_HOME));
    assert_eq!(tools.notes.caret(), 0);
    assert!(tools.key(VK_END));
    assert_eq!(tools.notes.caret(), 5);
    unsafe { canvas.EndDraw(None, None) }.unwrap();
}
