//! The context menu. With no chrome, this is where every control lives, so it
//! must work from the keyboard as well as the pointer. Pure model and layout;
//! the app performs the actions and the board draws it.
//!
//! Two pages keep it inside the fixed board: everyday controls on the main
//! page, set-and-forget options behind "Settings".

use crate::board::{BOARD_H, BOARD_W};
use crate::clock::Interval;
use crate::hotkeys::Modifier;
use crate::mesh::Rect;

/// Glyph size for menu text, in board units (SDL's 8 px font at 2x).
pub const GLYPH: f32 = 16.0;
pub const ITEM_H: f32 = 22.0;
pub const PAD: f32 = 6.0;
/// Space left of the labels for the focus bar.
pub const GUTTER: f32 = 4.0;
pub const WIDTH: f32 = 19.0 * GLYPH + 2.0 * PAD + GUTTER;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    StartStop,
    Interval,
    Audio,
    Haptics,
    Needle,
    TestRumble,
    Lock,
    ResetCounter,
    OpenSettings,
    Quit,
    Back,
    Transparency,
    Overlay,
    ReducedMotion,
    GlobalKeys,
    Modifier,
}

impl Action {
    pub const ALL: [Action; 16] = [
        Action::StartStop,
        Action::Interval,
        Action::Audio,
        Action::Haptics,
        Action::Needle,
        Action::TestRumble,
        Action::Lock,
        Action::ResetCounter,
        Action::OpenSettings,
        Action::Quit,
        Action::Back,
        Action::Transparency,
        Action::Overlay,
        Action::ReducedMotion,
        Action::GlobalKeys,
        Action::Modifier,
    ];

    /// Whether Left/Right (and click) step a value rather than run a command.
    pub fn is_adjustable(self) -> bool {
        matches!(self, Action::Interval | Action::Transparency | Action::Modifier)
    }

    /// Whether the menu stays open after the action, so several options
    /// can be changed in one visit.
    pub fn keeps_menu_open(self) -> bool {
        !matches!(self, Action::StartStop | Action::TestRumble | Action::ResetCounter | Action::Quit | Action::Overlay)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Main,
    Settings,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub action: Action,
    pub label: &'static str,
    pub value: String,
    pub enabled: bool,
}

/// App state the menu reflects, captured each time it is built.
#[derive(Clone, Copy, Debug)]
pub struct Model {
    pub running: bool,
    pub interval: Interval,
    pub audio: bool,
    pub haptics: bool,
    pub needle: bool,
    pub has_pad: bool,
    pub locked: bool,
    pub transparency: u8,
    pub overlay: bool,
    pub reduced_motion: bool,
    pub global_keys: bool,
    pub modifier: Modifier,
}

fn on_off(on: bool) -> String {
    if on { "On" } else { "Off" }.to_string()
}

/// A page's contents. On the main page, Quit is always last.
pub fn items(m: &Model, page: Page) -> Vec<Item> {
    let item = |action, label, value: String, enabled| Item { action, label, value, enabled };
    match page {
        Page::Main => vec![
            item(Action::StartStop, if m.running { "Stop" } else { "Start" }, "Space".into(), true),
            item(Action::Interval, "Interval", format!("<{:>2}s>", m.interval.seconds()), true),
            item(Action::Audio, "Audio", on_off(m.audio), true),
            item(Action::Haptics, "Haptics", if m.has_pad { on_off(m.haptics) } else { "No pad".into() }, true),
            item(Action::Needle, "Needle", on_off(m.needle), true),
            item(Action::TestRumble, "Test rumble", String::new(), m.has_pad),
            item(Action::Lock, "Lock board", on_off(m.locked), true),
            item(Action::ResetCounter, "Reset count", String::new(), true),
            item(Action::OpenSettings, "Settings", ">".into(), true),
            item(Action::Quit, "Quit", String::new(), true),
        ],
        Page::Settings => vec![
            item(Action::Back, "< Back", String::new(), true),
            item(Action::Transparency, "Transparent", format!("<{:>2}%>", m.transparency), true),
            item(Action::Overlay, "Overlay", on_off(m.overlay), true),
            item(Action::ReducedMotion, "Reduce motion", on_off(m.reduced_motion), true),
            item(Action::GlobalKeys, "Global keys", on_off(m.global_keys), true),
            item(Action::Modifier, "Modifier", m.modifier.label().to_string(), true),
        ],
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Menu {
    pub x: f32,
    pub y: f32,
    pub page: Page,
    pub selected: Option<usize>,
}

impl Menu {
    /// Open the main page with the top-left corner at the pointer, kept
    /// inside the board.
    pub fn at_pointer(x: f32, y: f32, count: usize) -> Self {
        let mut m = Self { x, y, page: Page::Main, selected: None };
        m.clamp(count);
        m
    }

    /// Open from the keyboard: centred, first item selected.
    pub fn centred(count: usize) -> Self {
        let mut m = Self::at_pointer((BOARD_W - WIDTH) / 2.0, (BOARD_H - height(count)) / 2.0, count);
        m.selected = Some(0);
        m
    }

    /// Switch page in place, re-clamped for the new height. The first item
    /// is selected when the switch came from the keyboard.
    pub fn show(&mut self, page: Page, count: usize, keyboard: bool) {
        self.page = page;
        self.selected = keyboard.then_some(0);
        self.clamp(count);
    }

    fn clamp(&mut self, count: usize) {
        self.x = self.x.clamp(0.0, (BOARD_W - WIDTH).max(0.0));
        self.y = self.y.clamp(0.0, (BOARD_H - height(count)).max(0.0));
    }

    pub fn rect(&self, count: usize) -> Rect {
        Rect { x: self.x, y: self.y, w: WIDTH, h: height(count) }
    }

    pub fn item_rect(&self, i: usize) -> Rect {
        Rect { x: self.x, y: self.y + PAD + i as f32 * ITEM_H, w: WIDTH, h: ITEM_H }
    }

    pub fn item_at(&self, x: f32, y: f32, count: usize) -> Option<usize> {
        (0..count).find(|&i| self.item_rect(i).contains(x, y))
    }

    /// Move the selection by `delta`, skipping disabled items and wrapping.
    pub fn step(&mut self, items: &[Item], delta: i32) {
        let n = items.len() as i32;
        if n == 0 || !items.iter().any(|i| i.enabled) {
            return;
        }
        let mut i = match self.selected {
            Some(s) => s as i32,
            None if delta > 0 => -1,
            None => n,
        };
        loop {
            i = (i + delta.signum()).rem_euclid(n);
            if items[i as usize].enabled {
                break;
            }
        }
        self.selected = Some(i as usize);
    }
}

pub fn height(count: usize) -> f32 {
    count as f32 * ITEM_H + 2.0 * PAD
}

/// Step an interval by `delta` seconds, wrapping 10 -> 1.
pub fn step_interval(interval: Interval, delta: i32) -> Interval {
    let s = (interval.seconds() as i32 - 1 + delta).rem_euclid(10) + 1;
    Interval::new(s as u8).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> Model {
        Model {
            running: false,
            interval: Interval::new(3).unwrap(),
            audio: true,
            haptics: true,
            needle: true,
            has_pad: false,
            locked: false,
            transparency: 0,
            overlay: false,
            reduced_motion: false,
            global_keys: false,
            modifier: Modifier::CtrlShift,
        }
    }

    #[test]
    fn every_page_fits_on_the_board() {
        const { assert!(WIDTH <= BOARD_W) };
        for page in [Page::Main, Page::Settings] {
            let items = items(&model(), page);
            assert!(height(items.len()) <= BOARD_H, "{page:?} too tall");
            for i in &items {
                let chars = i.label.len() + 1 + i.value.len();
                assert!(chars as f32 * GLYPH + 2.0 * PAD + GUTTER <= WIDTH, "{} does not fit", i.label);
            }
        }
        assert_eq!(items(&model(), Page::Main).last().unwrap().action, Action::Quit);
    }

    /// Keyboard reachability: starting from Menu-key open, Down/Up/Enter
    /// alone reach every action, each exactly once.
    #[test]
    fn keyboard_alone_reaches_every_action() {
        let mut m = model();
        m.has_pad = true; // a disabled item cannot be reached, by design
        let mut seen = Vec::new();
        let mut menu = Menu::centred(items(&m, Page::Main).len());
        for page in [Page::Main, Page::Settings] {
            let list = items(&m, page);
            for _ in 0..list.len() {
                let i = menu.selected.unwrap();
                seen.push(list[i].action);
                menu.step(&list, 1);
            }
            // "Enter" on Settings switches page from the keyboard.
            let next = items(&m, Page::Settings).len();
            menu.show(Page::Settings, next, true);
        }
        for action in Action::ALL {
            assert_eq!(seen.iter().filter(|&&a| a == action).count(), 1, "{action:?}");
        }
    }

    #[test]
    fn page_switch_reclamps_and_selects_from_keyboard() {
        let mut menu = Menu::at_pointer(0.0, 270.0, items(&model(), Page::Main).len());
        let n = items(&model(), Page::Settings).len();
        menu.show(Page::Settings, n, false);
        assert_eq!(menu.selected, None);
        assert!(menu.rect(n).y + menu.rect(n).h <= BOARD_H);
        menu.show(Page::Main, 10, true);
        assert_eq!(menu.selected, Some(0));
    }

    #[test]
    fn pointer_menu_is_clamped_inside() {
        let n = items(&model(), Page::Main).len();
        let m = Menu::at_pointer(390.0, 270.0, n);
        let r = m.rect(n);
        assert!(r.x + r.w <= BOARD_W && r.y + r.h <= BOARD_H);
        assert_eq!(m.selected, None);
    }

    #[test]
    fn hit_testing_finds_items() {
        let n = items(&model(), Page::Main).len();
        let m = Menu::at_pointer(10.0, 10.0, n);
        assert_eq!(m.item_at(20.0, m.y + PAD + 1.0, n), Some(0));
        assert_eq!(m.item_at(20.0, m.y + PAD + ITEM_H * 2.5, n), Some(2));
        assert_eq!(m.item_at(5.0, m.y + 20.0, n), None);
    }

    #[test]
    fn keyboard_skips_disabled_and_wraps() {
        let items = items(&model(), Page::Main); // no pad: Test rumble disabled
        let rumble = items.iter().position(|i| i.action == Action::TestRumble).unwrap();
        let mut m = Menu::centred(items.len());
        m.selected = Some(rumble - 1);
        m.step(&items, 1);
        assert_eq!(m.selected, Some(rumble + 1));
        m.step(&items, -1);
        assert_eq!(m.selected, Some(rumble - 1));
        m.selected = Some(items.len() - 1);
        m.step(&items, 1);
        assert_eq!(m.selected, Some(0));
        let mut fresh = Menu::at_pointer(0.0, 0.0, items.len());
        fresh.step(&items, -1);
        assert_eq!(fresh.selected, Some(items.len() - 1));
    }

    #[test]
    fn haptics_item_reports_missing_pad() {
        let mut m = model();
        assert_eq!(items(&m, Page::Main)[3].value, "No pad");
        m.has_pad = true;
        m.haptics = false;
        assert_eq!(items(&m, Page::Main)[3].value, "Off");
    }

    #[test]
    fn interval_steps_wrap() {
        let iv = |s| Interval::new(s).unwrap();
        assert_eq!(step_interval(iv(10), 1), iv(1));
        assert_eq!(step_interval(iv(1), -1), iv(10));
        assert_eq!(step_interval(iv(4), 1), iv(5));
    }
}
