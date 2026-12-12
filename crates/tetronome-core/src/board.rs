//! The needle board: needle motion, the graduated arc, the trail, and the
//! scene mesh. Pure geometry; the SDL crate only rasterises it.
//!
//! Positions along the swing are in `[-1, 1]`, left extreme to right extreme.
//! Strikes land at the extremes, where a cos-eased needle is slowest, the way
//! a real pendulum ticks.

use std::f64::consts::PI;

use crate::clock::{Interval, Strike, Tick};
use crate::menu::{self, Item, Menu};
use crate::mesh::{Color, Mesh, Rect, polar};

/// Logical board size. The window never resizes with the interval; only the
/// arc angle and graduation density change inside this frame.
pub const BOARD_W: f32 = 400.0;
pub const BOARD_H: f32 = 280.0;

const PIVOT: (f32, f32) = (BOARD_W / 2.0, BOARD_H - 30.0);
const NEEDLE_LEN: f32 = 196.0;
const NEEDLE_W: f32 = 3.0;
const HALO_W: f32 = 3.0;
const MARK_OUTER: f32 = 218.0;
const MARK_MINOR: f32 = 10.0;
const MARK_CENTRE: f32 = 14.0;
const MARK_MAJOR: f32 = 20.0;
const ARC_RADIUS: f32 = MARK_OUTER + 4.0;

/// Fraction of a swing the trail spans, at every interval and frame rate.
pub const TRAIL_SPAN: f64 = 0.08;
const TRAIL_SAMPLES: usize = 12;
const TRAIL_ALPHA: f32 = 0.30;

/// Text sizes, in board units per glyph (SDL's 8 px font at 2x and 1x).
pub const TEXT: f32 = 16.0;
pub const SMALL_TEXT: f32 = 8.0;

const COUNTER_POS: (f32, f32) = (14.0, 12.0);
/// Right edge of the readout, leaving room for the close button.
const READOUT_RIGHT: (f32, f32) = (BOARD_W - 38.0, 12.0);
const ICON_POS: (f32, f32) = (BOARD_W - 32.0, BOARD_H - 22.0);
const LOCK_POS: (f32, f32) = (BOARD_W - 64.0, BOARD_H - 22.0);
const NOTICE_Y: f32 = 112.0;

/// Top strip (counter and readout): the window's drag grip, since there is
/// no title bar. The board below it is the start/stop target.
pub const GRIP_H: f32 = 36.0;
/// Hover-revealed close button, top right.
pub const CLOSE: Rect = Rect { x: BOARD_W - 30.0, y: 0.0, w: 30.0, h: 30.0 };
/// Overlay mode's always-interactive handle, bottom left: drag to move,
/// right-click for the menu. It is how a click-through window is reached on
/// platforms where a held modifier cannot be seen.
pub const HANDLE: Rect = Rect { x: 6.0, y: BOARD_H - 32.0, w: 26.0, h: 26.0 };

/// What a point on the window does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Region {
    Close,
    Grip,
    Handle,
    Board,
}

pub fn region_at(x: f32, y: f32, overlay: bool) -> Region {
    if overlay {
        return if HANDLE.contains(x, y) { Region::Handle } else { Region::Board };
    }
    if CLOSE.contains(x, y) {
        Region::Close
    } else if y < GRIP_H {
        Region::Grip
    } else {
        Region::Board
    }
}

/// Total arc swept at an interval, in degrees: wider for slower intervals, a
/// bigger slower machine in the same frame. Prototype values (open question).
pub fn arc_degrees(interval_s: u8) -> f32 {
    let s = interval_s.clamp(1, 10) as f32;
    30.0 + (s - 1.0) * 30.0 / 9.0
}

/// Swing position at `phase` of a swing that began with strike `from`.
pub fn swing(phase: f64, from: Strike) -> f64 {
    let x = -(PI * phase.clamp(0.0, 1.0)).cos();
    match from {
        Strike::Left => x,
        Strike::Right => -x,
    }
}

/// Graduation positions: one per second of the swing, so each is crossed one
/// second apart. Because the needle is cos-eased, that is the arccos
/// distribution: sparse at centre, dense toward the extremes. At 1 s there is
/// only centre and the extremes.
pub fn graduations(interval_s: u8) -> Vec<f64> {
    let n = interval_s.clamp(1, 10) as u32;
    if n == 1 {
        return vec![-1.0, 0.0, 1.0];
    }
    (0..=n)
        .map(|k| {
            let x = -(PI * k as f64 / n as f64).cos();
            if x.abs() < 1e-12 { 0.0 } else { x }
        })
        .collect()
}

/// Where the needle is for a given heard audio position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Needle {
    pub x: f64,
    pub phase: f64,
    /// The strike that began the current swing.
    pub from: Strike,
    /// Seconds since that strike was heard.
    pub elapsed_s: f64,
    /// Length of the current swing, which sets the arc and graduations.
    pub swing_s: u8,
    pub running: bool,
}

impl Needle {
    /// At rest on the left extreme, where starting fires the first strike.
    pub fn rest(interval: Interval) -> Self {
        Self { x: -1.0, phase: 0.0, from: Strike::Left, elapsed_s: 0.0, swing_s: interval.seconds(), running: false }
    }
}

/// Needle state when the viewer hears audio position `heard` (fractional
/// frames). `strikes` are the run's known strikes in ascending order, the
/// last of them not yet rendered; empty while stopped.
pub fn needle_at(heard: f64, strikes: &[Tick], sample_rate: u32, interval: Interval) -> Needle {
    if strikes.is_empty() {
        return Needle::rest(interval);
    }
    let rate = sample_rate as f64;
    let Some(i) = strikes.iter().rposition(|t| t.position as f64 <= heard) else {
        // Started, but the first strike is not audible yet: hold at rest.
        return Needle { running: true, ..Needle::rest(interval) };
    };
    let a = strikes[i];
    let Some(b) = strikes.get(i + 1) else {
        // No following strike known: hold at the extreme just struck.
        let x = if a.strike() == Strike::Left { -1.0 } else { 1.0 };
        return Needle { x, from: a.strike(), running: true, ..Needle::rest(interval) };
    };
    let span = (b.position - a.position) as f64;
    let elapsed = heard - a.position as f64;
    let phase = (elapsed / span).clamp(0.0, 1.0);
    Needle {
        x: swing(phase, a.strike()),
        phase,
        from: a.strike(),
        elapsed_s: elapsed / rate,
        swing_s: (span / rate).round().clamp(1.0, 10.0) as u8,
        running: true,
    }
}

/// Trail samples behind the needle as `(position, alpha)`, spaced by phase
/// rather than by frame so the trail spans the same fraction of the swing at
/// every interval and refresh rate. It stops at the extreme it swung from.
pub fn trail(needle: &Needle) -> Vec<(f64, f32)> {
    if !needle.running {
        return Vec::new();
    }
    (1..=TRAIL_SAMPLES)
        .map(|k| (k, needle.phase - TRAIL_SPAN * k as f64 / TRAIL_SAMPLES as f64))
        .take_while(|&(_, p)| p >= 0.0)
        .map(|(k, p)| (swing(p, needle.from), TRAIL_ALPHA * (1.0 - k as f32 / (TRAIL_SAMPLES + 1) as f32)))
        .collect()
}

/// Elapsed time within the tick, truncated to centiseconds (`"3.47"`).
/// Finer digits are unreadable at display refresh rates.
pub fn format_elapsed(secs: f64) -> String {
    let cs = (secs.max(0.0) * 100.0).floor() as u64;
    format!("{}.{:02}", cs / 100, cs % 100)
}

/// One luminance-first palette. Hue is decoration only: the two extremes
/// differ by position, and blue/orange survive every colour-vision type.
pub struct Palette {
    pub background: Color,
    pub mark: Color,
    pub mark_major: Color,
    pub left: Color,
    pub right: Color,
    pub needle: Color,
    /// Behind the needle.
    pub halo: Color,
    /// Behind marks, text and icons: strong enough to keep 3:1 (graphics)
    /// and 4.5:1 (text) against a white backdrop at full transparency.
    pub outline: Color,
    pub text: Color,
    pub panel: Color,
    pub highlight: Color,
    pub disabled: Color,
}

pub const RUNNING: Palette = Palette {
    background: Color::grey(0.09),
    mark: Color::grey(0.55),
    mark_major: Color::grey(0.80),
    left: Color::rgb(0.45, 0.70, 1.00),
    right: Color::rgb(1.00, 0.66, 0.30),
    needle: Color::grey(0.97),
    halo: Color { r: 0.0, g: 0.0, b: 0.0, a: 0.65 },
    outline: Color { r: 0.0, g: 0.0, b: 0.0, a: 0.95 },
    text: Color::grey(0.80),
    panel: Color::grey(0.16),
    highlight: Color::grey(0.32),
    disabled: Color::grey(0.50),
};

/// How far stopped dims each element: as far as possible while graphics
/// keep 3:1 and text 4.5:1 against the stopped background.
const STOPPED_DIM: f32 = 0.70;

/// Stopped reads as deliberately dim and desaturated, never as broken.
pub fn palette(running: bool) -> Palette {
    if running {
        return RUNNING;
    }
    let dim = |c: Color| {
        let l = c.luminance();
        Color { a: c.a, ..Color::grey(l * STOPPED_DIM) }
    };
    Palette {
        background: Color::grey(0.06),
        mark: dim(RUNNING.mark),
        mark_major: dim(RUNNING.mark_major),
        left: dim(RUNNING.left),
        right: dim(RUNNING.right),
        needle: dim(RUNNING.needle),
        text: dim(RUNNING.text),
        ..RUNNING
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HapticsState {
    /// A pad is attached and rumble is on.
    Active,
    /// A pad is attached but the user turned rumble off.
    Muted,
    /// No rumble-capable pad: the crossed-out controller.
    NoPad,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseButton {
    Hidden,
    Shown,
    /// Pointer is over it.
    Hot,
}

pub struct Scene<'a> {
    pub needle: Needle,
    /// The visual cue can be turned off like the other two; the scale and
    /// readout stay.
    pub show_needle: bool,
    pub haptics: HapticsState,
    pub reduced_motion: bool,
    /// Background opacity, 0.4 to 1. Everything drawn on it stays opaque.
    pub opacity: f32,
    pub counter: &'a str,
    pub readout: &'a str,
    pub close: CloseButton,
    pub overlay: bool,
    pub locked: bool,
    pub notice: Option<&'a str>,
    pub menu: Option<(&'a Menu, &'a [Item])>,
    /// Progress of a modifier+Esc hold, `[0, 1)`, while one is under way.
    pub quit_progress: Option<f32>,
}

impl<'a> Scene<'a> {
    /// A plain board: opaque, no chrome, no menu.
    pub fn basic(needle: Needle, counter: &'a str, readout: &'a str) -> Self {
        Self {
            needle,
            show_needle: true,
            haptics: HapticsState::Active,
            reduced_motion: false,
            opacity: 1.0,
            counter,
            readout,
            close: CloseButton::Hidden,
            overlay: false,
            locked: false,
            notice: None,
            menu: None,
            quit_progress: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Right,
    Centre,
}

/// Text for the renderer to draw over the mesh, in board units. `y` is the
/// top of the glyphs; `size` is the glyph width and height.
#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    pub x: f32,
    pub y: f32,
    pub text: String,
    pub color: Color,
    pub align: Align,
    pub size: f32,
    /// Draw a dark outline behind the glyphs, for text that may sit over an
    /// arbitrary backdrop (a transparent board over a game).
    pub halo: bool,
}

impl Label {
    /// Left edge after alignment.
    pub fn left(&self) -> f32 {
        let w = self.text.chars().count() as f32 * self.size;
        match self.align {
            Align::Left => self.x,
            Align::Right => self.x - w,
            Align::Centre => self.x - w / 2.0,
        }
    }
}

/// One drawing pass: a slice of the mesh's triangles, then text on top.
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    /// Range into `Mesh::indices`.
    pub indices: std::ops::Range<usize>,
    pub labels: Vec<Label>,
}

/// Build the board into `mesh`, scaled by `scale` output pixels per board
/// unit. Returns layers to draw in order, each its triangles then its text
/// (in board units): board, then menu, then notices, so a panel always
/// covers the text beneath it and feedback stays visible over the menu.
pub fn build(mesh: &mut Mesh, scene: &Scene, scale: f32) -> Vec<Layer> {
    let pal = palette(scene.needle.running);
    let s = |(x, y): (f32, f32)| (x * scale, y * scale);
    let pivot = s(PIVOT);
    let half = (arc_degrees(scene.needle.swing_s) / 2.0).to_radians();
    let angle = |x: f64| x as f32 * half;
    let mut layers = Vec::new();
    let mut labels = Vec::new();
    let mut start = 0;
    let mut close_layer = |mesh: &Mesh, labels: &mut Vec<Label>| {
        layers.push(Layer { indices: start..mesh.indices.len(), labels: std::mem::take(labels) });
        start = mesh.indices.len();
    };
    // Board text may sit over any backdrop, so it is outlined; text on the
    // opaque menu and notice panels is not.
    let label = |x: f32, y: f32, text: &str, color: Color, align: Align, size: f32| Label {
        x,
        y,
        text: text.to_string(),
        color,
        align,
        size,
        halo: false,
    };
    let outlined = |l: Label| Label { halo: true, ..l };

    // Scale: thin arc plus graduations, extremes longest.
    mesh.arc(pivot, ARC_RADIUS * scale, -half, half, 1.0 * scale, pal.mark.with_alpha(0.5));
    for x in graduations(scene.needle.swing_s) {
        let (len, width, color) = if x <= -1.0 {
            (MARK_MAJOR, 2.5, pal.left)
        } else if x >= 1.0 {
            (MARK_MAJOR, 2.5, pal.right)
        } else if x == 0.0 {
            (MARK_CENTRE, 2.0, pal.mark_major)
        } else {
            (MARK_MINOR, 1.5, pal.mark)
        };
        let a = angle(x);
        let outer = polar(pivot, MARK_OUTER * scale, a);
        let inner = polar(pivot, (MARK_OUTER - len) * scale, a);
        mesh.line(inner, outer, (width + HALO_W) * scale, pal.outline);
        mesh.line(inner, outer, width * scale, color);
    }

    if scene.show_needle && !scene.reduced_motion {
        for (x, alpha) in trail(&scene.needle) {
            mesh.line(
                pivot,
                polar(pivot, NEEDLE_LEN * scale, angle(x)),
                NEEDLE_W * scale,
                pal.needle.with_alpha(alpha),
            );
        }
    }

    // Needle at full opacity always, with a contrast halo for any backdrop.
    if scene.show_needle {
        let tip = polar(pivot, NEEDLE_LEN * scale, angle(scene.needle.x));
        mesh.line(pivot, tip, (NEEDLE_W + HALO_W) * scale, pal.halo);
        mesh.line(pivot, tip, NEEDLE_W * scale, pal.needle);
        mesh.disc(pivot, 7.0 * scale, pal.halo);
        mesh.disc(pivot, 5.5 * scale, pal.needle);
    }

    // Corner chrome.
    // Icons get the same outline as marks, drawn as a wider pass beneath.
    // The haptics state is carried by shape at full contrast: plain (on),
    // a small cross badge (turned off), a long slash (no pad).
    let pad = 2.5 * scale;
    controller(mesh, s(ICON_POS), scale, pal.outline, None, pad);
    match scene.haptics {
        HapticsState::Active => controller(mesh, s(ICON_POS), scale, pal.mark_major, None, 0.0),
        HapticsState::Muted => {
            controller(mesh, s(ICON_POS), scale, pal.mark_major, None, 0.0);
            off_badge(mesh, s(ICON_POS), scale, &pal);
        }
        HapticsState::NoPad => controller(mesh, s(ICON_POS), scale, pal.mark_major, Some(&pal), 0.0),
    }
    if scene.locked {
        padlock(mesh, s(LOCK_POS), scale, pal.outline, pad);
        padlock(mesh, s(LOCK_POS), scale, pal.mark_major, 0.0);
    }
    if scene.overlay {
        handle(mesh, scale, &pal);
    }
    if scene.close != CloseButton::Hidden {
        close_button(mesh, scale, &pal, scene.close == CloseButton::Hot);
    }
    let quitting = scene.quit_progress.map(|p| {
        // A bar across the grip strip fills as the hold runs; releasing
        // empties it. Drawn opaque, so it reads at any transparency.
        let track = Rect { x: 10.0, y: GRIP_H - 6.0, w: BOARD_W - 20.0, h: 4.0 };
        mesh.rect(track.scaled(scale), RUNNING.panel);
        mesh.rect(Rect { w: track.w * p.clamp(0.0, 1.0), ..track }.scaled(scale), RUNNING.needle);
    });

    let (cx, cy) = COUNTER_POS;
    let (rx, ry) = READOUT_RIGHT;
    labels.push(outlined(label(cx, cy, scene.counter, pal.text, Align::Left, TEXT)));
    labels.push(outlined(label(rx, ry, scene.readout, pal.text, Align::Right, TEXT)));
    if quitting.is_some() {
        labels.push(outlined(label(BOARD_W / 2.0, 14.0, "Hold to quit", RUNNING.needle, Align::Centre, SMALL_TEXT)));
    }

    close_layer(mesh, &mut labels);

    if let Some((m, items)) = scene.menu {
        // Panels stay opaque at any transparency and in any run state.
        let pal = &RUNNING;
        let r = m.rect(items.len());
        mesh.rect(Rect { x: r.x - 1.0, y: r.y - 1.0, w: r.w + 2.0, h: r.h + 2.0 }.scaled(scale), pal.halo);
        mesh.rect(r.scaled(scale), pal.panel);
        for (i, item) in items.iter().enumerate() {
            let ir = m.item_rect(i);
            if m.selected == Some(i) && item.enabled {
                // Focus is a shape (the bar), not only a lighter row.
                mesh.rect(Rect { x: ir.x + 2.0, w: ir.w - 4.0, ..ir }.scaled(scale), pal.highlight);
                mesh.rect(
                    Rect { x: ir.x + 2.0, y: ir.y + 3.0, w: FOCUS_BAR_W, h: ir.h - 6.0 }.scaled(scale),
                    pal.needle,
                );
            }
            if item.action == menu::Action::Quit {
                let y = ir.y * scale;
                mesh.line(((ir.x + 6.0) * scale, y), ((ir.x + ir.w - 6.0) * scale, y), scale, pal.mark.with_alpha(0.5));
            }
            let color = if item.enabled { pal.needle } else { pal.disabled };
            let ty = ir.y + (menu::ITEM_H - menu::GLYPH) / 2.0;
            labels.push(label(ir.x + menu::PAD + menu::GUTTER, ty, item.label, color, Align::Left, menu::GLYPH));
            if !item.value.is_empty() {
                let vc = if item.enabled { pal.text } else { pal.disabled };
                labels.push(label(ir.x + ir.w - menu::PAD, ty, &item.value, vc, Align::Right, menu::GLYPH));
            }
        }
    }
    close_layer(mesh, &mut labels);

    if let Some(text) = scene.notice {
        let lines = wrap(text, ((BOARD_W - 32.0) / SMALL_TEXT) as usize);
        let line_h = SMALL_TEXT + 4.0;
        let widest = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0) as f32 * SMALL_TEXT;
        let h = lines.len() as f32 * line_h - 4.0;
        let r = Rect { x: (BOARD_W - widest) / 2.0 - 8.0, y: NOTICE_Y - 6.0, w: widest + 16.0, h: h + 12.0 };
        mesh.rect(r.scaled(scale), pal.panel);
        for (i, line) in lines.iter().enumerate() {
            let y = NOTICE_Y + i as f32 * line_h;
            labels.push(label(BOARD_W / 2.0, y, line, RUNNING.text, Align::Centre, SMALL_TEXT));
        }
    }

    close_layer(mesh, &mut labels);
    layers
}

/// Greedy word wrap to at most `width` characters per line. Words longer
/// than a line are split.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let mut word = word.to_string();
        while word.chars().count() > width {
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            let rest = word.split_off(word.char_indices().nth(width).map_or(word.len(), |(i, _)| i));
            lines.push(std::mem::replace(&mut word, rest));
        }
        let needed = line.chars().count() + usize::from(!line.is_empty()) + word.chars().count();
        if needed > width && !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(&word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// Focus indicator width on the selected menu row, in board units.
const FOCUS_BAR_W: f32 = 2.5;

/// Small cross on a backed disc at the icon's top-right: "turned off",
/// distinct in shape from the full-width "no pad" slash.
fn off_badge(mesh: &mut Mesh, (cx, cy): (f32, f32), scale: f32, pal: &Palette) {
    let (bx, by) = (cx + 13.0 * scale, cy - 8.0 * scale);
    mesh.disc((bx, by), 6.5 * scale, pal.outline);
    mesh.disc((bx, by), 5.0 * scale, pal.background);
    let d = 2.6 * scale;
    let w = 1.6 * scale;
    mesh.line((bx - d, by - d), (bx + d, by + d), w, pal.text);
    mesh.line((bx - d, by + d), (bx + d, by - d), w, pal.text);
}

/// Gamepad outline, widened by `pad` (for the outline pass). With
/// `crossed`, a slash through it: the slash is the "no rumble" signal,
/// never a colour tint.
fn controller(mesh: &mut Mesh, (cx, cy): (f32, f32), scale: f32, c: Color, crossed: Option<&Palette>, pad: f32) {
    let (hw, r) = (8.0 * scale, 7.0 * scale);
    let w = 1.6 * scale + pad;
    let pi = std::f32::consts::PI;
    mesh.line((cx - hw, cy - r), (cx + hw, cy - r), w, c);
    mesh.line((cx - hw, cy + r), (cx + hw, cy + r), w, c);
    mesh.arc((cx - hw, cy), r, -pi, 0.0, w, c);
    mesh.arc((cx + hw, cy), r, 0.0, pi, w, c);
    mesh.disc((cx - hw, cy), 1.8 * scale + pad / 2.0, c);
    mesh.disc((cx + hw, cy), 1.8 * scale + pad / 2.0, c);
    if let Some(pal) = crossed {
        let (a, b) = ((cx - 17.0 * scale, cy + 12.0 * scale), (cx + 17.0 * scale, cy - 12.0 * scale));
        mesh.line(a, b, 5.0 * scale, pal.background);
        mesh.line(a, b, 2.0 * scale, pal.text);
    }
}

fn padlock(mesh: &mut Mesh, (cx, cy): (f32, f32), scale: f32, c: Color, pad: f32) {
    let h = pad / 2.0;
    let body = Rect { x: cx - 6.0 * scale - h, y: cy - 2.0 * scale - h, w: 12.0 * scale + pad, h: 9.0 * scale + pad };
    mesh.rect(body, c);
    let pi = std::f32::consts::PI;
    let w = 1.8 * scale + pad;
    mesh.arc((cx, cy - 2.0 * scale), 4.0 * scale, -pi / 2.0, pi / 2.0, w, c);
    mesh.line((cx - 4.0 * scale, cy - 2.0 * scale), (cx - 4.0 * scale, cy - 1.0 * scale), w, c);
    mesh.line((cx + 4.0 * scale, cy - 2.0 * scale), (cx + 4.0 * scale, cy - 1.0 * scale), w, c);
}

/// Grip: a backed box of dots, legible over any game backdrop.
fn handle(mesh: &mut Mesh, scale: f32, pal: &Palette) {
    mesh.rect(HANDLE.scaled(scale), pal.halo);
    let inner = Rect { x: HANDLE.x + 1.5, y: HANDLE.y + 1.5, w: HANDLE.w - 3.0, h: HANDLE.h - 3.0 };
    mesh.rect(inner.scaled(scale), RUNNING.panel);
    let (cx, cy) = HANDLE.centre();
    for i in -1..=1 {
        for j in [-1.0f32, 1.0] {
            let p = ((cx + j * 3.5) * scale, (cy + i as f32 * 5.0) * scale);
            mesh.disc(p, 1.6 * scale, RUNNING.mark_major);
        }
    }
}

fn close_button(mesh: &mut Mesh, scale: f32, pal: &Palette, hot: bool) {
    let (cx, cy) = CLOSE.centre();
    let c = if hot { RUNNING.needle } else { pal.text };
    if hot {
        mesh.disc((cx * scale, cy * scale), 11.0 * scale, RUNNING.highlight);
    }
    let d = 5.0;
    for (a, b) in [((cx - d, cy - d), (cx + d, cy + d)), ((cx - d, cy + d), (cx + d, cy - d))] {
        mesh.line((a.0 * scale, a.1 * scale), (b.0 * scale, b.1 * scale), 2.0 * scale, c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tick(index: u64, run_index: u64, position: u64) -> Tick {
        Tick { index, run_index, position }
    }

    #[test]
    fn swing_rests_at_extremes_and_alternates() {
        assert_eq!(swing(0.0, Strike::Left), -1.0);
        assert!((swing(1.0, Strike::Left) - 1.0).abs() < 1e-12);
        assert!(swing(0.5, Strike::Left).abs() < 1e-12);
        assert_eq!(swing(0.0, Strike::Right), 1.0);
        // Slow at the extremes, fast through the centre.
        let near_end = swing(0.05, Strike::Left) - swing(0.0, Strike::Left);
        let near_mid = swing(0.55, Strike::Left) - swing(0.5, Strike::Left);
        assert!(near_end < near_mid / 5.0);
    }

    #[test]
    fn graduations_are_one_second_apart_in_time() {
        assert_eq!(graduations(1), vec![-1.0, 0.0, 1.0]);
        for n in 2..=10u8 {
            let g = graduations(n);
            assert_eq!(g.len(), n as usize + 1);
            for (k, &x) in g.iter().enumerate() {
                // The needle reaches mark k exactly k seconds into the swing.
                let at = swing(k as f64 / n as f64, Strike::Left);
                assert!((at - x).abs() < 1e-9, "n={n} k={k}");
            }
            // Denser toward the extremes (at 2 s the only inner mark is centre).
            if n >= 3 {
                assert!(g[1] - g[0] < g[n as usize / 2 + 1] - g[n as usize / 2]);
            }
        }
    }

    #[test]
    fn arc_widens_with_interval() {
        assert_eq!(arc_degrees(1), 30.0);
        assert_eq!(arc_degrees(10), 60.0);
        assert!(arc_degrees(5) > arc_degrees(4));
    }

    #[test]
    fn needle_follows_the_heard_position() {
        let iv = Interval::new(2).unwrap();
        let strikes = [tick(4, 0, 1_000), tick(5, 1, 97_000)];
        let n = needle_at(1_000.0 + 48_000.0, &strikes, 48_000, iv);
        assert!(n.running);
        assert_eq!(n.from, Strike::Left);
        assert_eq!(n.phase, 0.5);
        assert!(n.x.abs() < 1e-12);
        assert_eq!(n.elapsed_s, 1.0);
        assert_eq!(n.swing_s, 2);
    }

    #[test]
    fn needle_rests_left_before_first_strike_and_when_stopped() {
        let iv = Interval::new(3).unwrap();
        assert_eq!(needle_at(0.0, &[], 48_000, iv), Needle::rest(iv));
        let n = needle_at(10.0, &[tick(0, 0, 500), tick(1, 1, 144_500)], 48_000, iv);
        assert!(n.running);
        assert_eq!(n.x, -1.0);
    }

    #[test]
    fn swing_length_comes_from_the_strikes_not_the_setting() {
        // Interval changed to 5 s, but this swing is still the old 1 s one.
        let strikes = [tick(0, 0, 0), tick(1, 1, 48_000), tick(2, 2, 288_000)];
        let n = needle_at(24_000.0, &strikes, 48_000, Interval::new(5).unwrap());
        assert_eq!(n.swing_s, 1);
        let n = needle_at(60_000.0, &strikes, 48_000, Interval::new(5).unwrap());
        assert_eq!(n.swing_s, 5);
        assert_eq!(n.from, Strike::Right);
    }

    #[test]
    fn trail_spans_a_fixed_phase_fraction_and_stops_at_the_extreme() {
        let mut n = Needle { running: true, phase: 0.5, ..Needle::rest(Interval::MIN) };
        n.x = swing(0.5, n.from);
        let t = trail(&n);
        assert_eq!(t.len(), TRAIL_SAMPLES);
        let tail = t.last().unwrap().0;
        assert!((tail - swing(0.5 - TRAIL_SPAN, Strike::Left)).abs() < 1e-12);
        n.phase = 0.02;
        assert!(trail(&n).len() < TRAIL_SAMPLES / 2);
        assert!(trail(&Needle::rest(Interval::MIN)).is_empty());
    }

    #[test]
    fn elapsed_truncates_to_centiseconds() {
        assert_eq!(format_elapsed(0.0), "0.00");
        assert_eq!(format_elapsed(3.479), "3.47");
        assert_eq!(format_elapsed(9.999), "9.99");
        assert_eq!(format_elapsed(-0.001), "0.00");
    }

    // --- Accessibility: every pair that carries meaning is checked by WCAG
    // contrast, which depends on luminance alone. Passing these is the
    // automated form of "desaturate the screenshot and confirm it reads".

    use crate::mesh::contrast_ratio;

    const TEXT_MIN: f32 = 4.5;
    const GRAPHIC_MIN: f32 = 3.0;

    fn assert_contrast(name: &str, a: Color, b: Color, min: f32) {
        let r = contrast_ratio(a, b);
        assert!(r >= min, "{name}: {r:.2}:1 < {min}:1");
    }

    #[test]
    fn board_elements_meet_contrast_running_and_stopped() {
        for running in [true, false] {
            let p = palette(running);
            let bg = p.background;
            let tag = if running { "running" } else { "stopped" };
            assert_contrast(&format!("{tag} needle"), p.needle, bg, GRAPHIC_MIN);
            assert_contrast(&format!("{tag} text"), p.text, bg, TEXT_MIN);
            assert_contrast(&format!("{tag} minor mark"), p.mark, bg, GRAPHIC_MIN);
            assert_contrast(&format!("{tag} major mark"), p.mark_major, bg, GRAPHIC_MIN);
            assert_contrast(&format!("{tag} left extreme"), p.left, bg, GRAPHIC_MIN);
            assert_contrast(&format!("{tag} right extreme"), p.right, bg, GRAPHIC_MIN);
        }
    }

    #[test]
    fn running_and_stopped_differ_clearly() {
        let (run, stop) = (palette(true), palette(false));
        let ratio = contrast_ratio(run.needle, run.background) / contrast_ratio(stop.needle, stop.background);
        assert!(ratio >= 1.5, "needle contrast only drops {ratio:.2}x when stopped");
        for (a, b) in [(run.needle, stop.needle), (run.left, stop.left), (run.mark, stop.mark)] {
            assert!(b.luminance() < a.luminance());
            assert!(b.r == b.g && b.g == b.b, "stopped is fully desaturated");
        }
    }

    #[test]
    fn haptics_states_are_told_apart_by_shape() {
        let needle = Needle::rest(Interval::MIN);
        let count = |state| {
            let mut m = Mesh::default();
            build(&mut m, &Scene { haptics: state, ..Scene::basic(needle, "", "") }, 1.0);
            m.triangle_count()
        };
        let (on, off, none) = (count(HapticsState::Active), count(HapticsState::Muted), count(HapticsState::NoPad));
        assert!(off > on && none > on && off != none);
    }

    #[test]
    fn menu_meets_contrast() {
        let p = &RUNNING;
        assert_contrast("item label", p.needle, p.panel, TEXT_MIN);
        assert_contrast("item value", p.text, p.panel, TEXT_MIN);
        assert_contrast("selected label", p.needle, p.highlight, TEXT_MIN);
        assert_contrast("selected value", p.text, p.highlight, TEXT_MIN);
        assert_contrast("focus bar", p.needle, p.highlight, GRAPHIC_MIN);
        assert_contrast("disabled item", p.disabled, p.panel, GRAPHIC_MIN);
        assert!(contrast_ratio(p.needle, p.disabled) >= 1.5, "disabled must look disabled");
        assert_contrast("notice text", p.text, p.panel, TEXT_MIN);
    }

    /// At full transparency over a white game, the only thing between an
    /// outlined element and the backdrop is its outline. Light elements on
    /// a dark outline are worst on white, so this is the worst case.
    #[test]
    fn outlines_hold_contrast_over_a_white_backdrop() {
        let white = Color::grey(1.0);
        let p = palette(true);
        let (halo, outline) = (p.halo.over(white), p.outline.over(white));
        assert_contrast("needle on halo", p.needle, halo, GRAPHIC_MIN);
        assert_contrast("mark on outline", p.mark, outline, GRAPHIC_MIN);
        assert_contrast("left extreme on outline", p.left, outline, GRAPHIC_MIN);
        assert_contrast("right extreme on outline", p.right, outline, GRAPHIC_MIN);
        assert_contrast("text on outline", p.text, outline, TEXT_MIN);
        let stopped = palette(false);
        let outline = stopped.outline.over(white);
        assert_contrast("stopped mark on outline", stopped.mark, outline, GRAPHIC_MIN);
        assert_contrast("stopped text on outline", stopped.text, outline, TEXT_MIN);
    }

    #[test]
    fn board_text_is_outlined_and_panel_text_is_not() {
        let items = menu::items(
            &menu::Model {
                running: false,
                interval: Interval::MIN,
                audio: true,
                haptics: true,
                needle: true,
                has_pad: true,
                locked: false,
                transparency: 0,
                overlay: false,
                reduced_motion: false,
                global_keys: false,
                modifier: crate::hotkeys::Modifier::Shift,
            },
            menu::Page::Main,
        );
        let m = Menu::at_pointer(0.0, 0.0, items.len());
        let scene = Scene {
            menu: Some((&m, &items)),
            notice: Some("hi"),
            ..Scene::basic(Needle::rest(Interval::MIN), "1", "0.00")
        };
        let layers = build(&mut Mesh::default(), &scene, 1.0);
        assert!(layers[0].labels.iter().all(|l| l.halo));
        assert!(layers[1].labels.iter().chain(&layers[2].labels).all(|l| !l.halo));
    }

    #[test]
    fn hiding_the_needle_removes_it_and_its_trail() {
        let needle = Needle { running: true, phase: 0.5, ..Needle::rest(Interval::MAX) };
        let mut shown = Mesh::default();
        build(&mut shown, &Scene::basic(needle, "", ""), 1.0);
        let mut hidden = Mesh::default();
        build(&mut hidden, &Scene { show_needle: false, ..Scene::basic(needle, "", "") }, 1.0);
        assert!(hidden.triangle_count() + 50 < shown.triangle_count());
    }

    #[test]
    fn stopped_palette_is_dimmer_and_grey() {
        let (run, stop) = (palette(true), palette(false));
        for (a, b) in [(run.needle, stop.needle), (run.left, stop.left), (run.mark, stop.mark)] {
            assert!(b.luminance() < a.luminance());
            assert!(b.r == b.g && b.g == b.b);
        }
    }

    #[test]
    fn extremes_differ_from_marks_by_luminance_not_just_hue() {
        let p = palette(true);
        assert!((p.left.luminance() - p.mark.luminance()).abs() > 0.1);
        assert!((p.needle.luminance() - p.background.luminance()) > 0.8);
    }

    #[test]
    fn crossed_out_icon_only_without_pad() {
        let needle = Needle::rest(Interval::MAX);
        let mut with = Mesh::default();
        build(&mut with, &Scene::basic(needle, "1", "0.00"), 1.0);
        let mut without = Mesh::default();
        build(&mut without, &Scene { haptics: HapticsState::NoPad, ..Scene::basic(needle, "1", "0.00") }, 1.0);
        assert!(without.triangle_count() > with.triangle_count());
        assert!(with.indices.iter().all(|&i| (i as usize) < with.vertices.len()));
    }

    #[test]
    fn regions_split_grip_close_and_board() {
        assert_eq!(region_at(200.0, 10.0, false), Region::Grip);
        assert_eq!(region_at(BOARD_W - 10.0, 10.0, false), Region::Close);
        assert_eq!(region_at(200.0, 150.0, false), Region::Board);
        assert_eq!(region_at(HANDLE.x + 5.0, HANDLE.y + 5.0, false), Region::Board);
        assert_eq!(region_at(HANDLE.x + 5.0, HANDLE.y + 5.0, true), Region::Handle);
        assert_eq!(region_at(200.0, 10.0, true), Region::Board);
    }

    #[test]
    fn menu_labels_sit_inside_the_menu() {
        let model = menu::Model {
            running: true,
            interval: Interval::MAX,
            audio: true,
            haptics: true,
            has_pad: true,
            locked: false,
            transparency: 60,
            overlay: false,
            reduced_motion: false,
            needle: true,
            global_keys: true,
            modifier: crate::hotkeys::Modifier::CtrlShift,
        };
        let items = menu::items(&model, menu::Page::Main);
        let m = Menu::at_pointer(100.0, 30.0, items.len());
        let scene = Scene { menu: Some((&m, &items)), ..Scene::basic(Needle::rest(Interval::MIN), "", "") };
        let layers = build(&mut Mesh::default(), &scene, 1.0);
        let r = m.rect(items.len());
        let menu_labels: Vec<_> = layers[1].labels.iter().collect();
        assert!(menu_labels.len() > items.len());
        for l in menu_labels {
            let right = l.left() + l.text.chars().count() as f32 * l.size;
            assert!(l.left() >= r.x && right <= r.x + r.w && l.y >= r.y && l.y + l.size <= r.y + r.h, "{l:?}");
        }
    }

    #[test]
    fn layers_cover_the_mesh_in_order_with_notices_on_top() {
        let items = menu::items(
            &menu::Model {
                running: false,
                interval: Interval::MIN,
                audio: true,
                haptics: true,
                has_pad: true,
                locked: false,
                transparency: 0,
                overlay: false,
                reduced_motion: false,
                needle: true,
                global_keys: false,
                modifier: crate::hotkeys::Modifier::Shift,
            },
            menu::Page::Main,
        );
        let m = Menu::at_pointer(0.0, 0.0, items.len());
        let scene = Scene {
            menu: Some((&m, &items)),
            notice: Some("Haptics off"),
            ..Scene::basic(Needle::rest(Interval::MIN), "1", "0.00")
        };
        let mut mesh = Mesh::default();
        let layers = build(&mut mesh, &scene, 1.0);
        assert_eq!(layers.len(), 3);
        assert_eq!(layers[0].indices.start, 0);
        assert_eq!(layers[2].indices.end, mesh.indices.len());
        for w in layers.windows(2) {
            assert_eq!(w[0].indices.end, w[1].indices.start);
        }
        assert_eq!(layers[0].labels[1].text, "0.00");
        assert_eq!(layers[2].labels[0].text, "Haptics off");
    }

    #[test]
    fn notices_wrap_inside_the_board() {
        assert_eq!(wrap("one two three", 7), vec!["one two", "three"]);
        assert_eq!(wrap("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
        assert!(wrap("", 10).is_empty());
        let text = "Overlay: clicks pass through. Use the handle to move or open the menu";
        let scene = Scene { notice: Some(text), ..Scene::basic(Needle::rest(Interval::MIN), "", "") };
        let layers = build(&mut Mesh::default(), &scene, 1.0);
        let notice: Vec<_> = layers.last().unwrap().labels.iter().collect();
        assert!(notice.len() >= 2);
        for l in notice {
            assert!(l.left() >= 0.0 && l.left() + l.text.chars().count() as f32 * l.size <= BOARD_W);
        }
    }

    #[test]
    fn counter_and_readout_clear_the_close_button() {
        let labels = build(&mut Mesh::default(), &Scene::basic(Needle::rest(Interval::MIN), "999,999", "9.99"), 1.0)
            .swap_remove(0)
            .labels;
        let readout = &labels[1];
        assert!(readout.left() + 4.0 * TEXT <= CLOSE.x);
        assert!(labels[0].y + TEXT <= GRIP_H);
    }
}
