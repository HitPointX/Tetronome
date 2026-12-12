//! Interaction modifier and the hold-to-quit gesture. Pure logic: platform
//! code samples the keyboard and feeds it in.

/// The key(s) held to make a click-through overlay interactive, and that
/// combine with Esc to quit. Shift is sprint in most games, so a player
/// holding it over the overlay would have clicks eaten; Ctrl+Shift is the
/// gaming preset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Modifier {
    #[default]
    Shift,
    CtrlShift,
    Ctrl,
    Alt,
}

const ALL: [Modifier; 4] = [Modifier::Shift, Modifier::CtrlShift, Modifier::Ctrl, Modifier::Alt];

impl Modifier {
    pub fn label(self) -> &'static str {
        match self {
            Modifier::Shift => "Shift",
            Modifier::CtrlShift => "Ctrl+Shift",
            Modifier::Ctrl => "Ctrl",
            Modifier::Alt => "Alt",
        }
    }

    /// Stable name for the settings file.
    pub fn key(self) -> &'static str {
        match self {
            Modifier::Shift => "shift",
            Modifier::CtrlShift => "ctrl+shift",
            Modifier::Ctrl => "ctrl",
            Modifier::Alt => "alt",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        ALL.into_iter().find(|m| m.key() == s)
    }

    pub fn step(self, delta: i32) -> Self {
        let i = ALL.iter().position(|&m| m == self).unwrap_or(0) as i32;
        ALL[(i + delta).rem_euclid(ALL.len() as i32) as usize]
    }

    /// Trigger for the quit shortcut, in the XDG shortcuts format the
    /// desktop portal expects.
    pub fn portal_trigger(self) -> &'static str {
        match self {
            Modifier::Shift => "SHIFT+Escape",
            Modifier::CtrlShift => "CTRL+SHIFT+Escape",
            Modifier::Ctrl => "CTRL+Escape",
            Modifier::Alt => "ALT+Escape",
        }
    }

    /// Whether the modifier is down. Extra keys are allowed (Ctrl+Shift also
    /// satisfies Shift), so a sloppy chord never blocks the user.
    pub fn held(self, k: &Keys) -> bool {
        match self {
            Modifier::Shift => k.shift,
            Modifier::CtrlShift => k.ctrl && k.shift,
            Modifier::Ctrl => k.ctrl,
            Modifier::Alt => k.alt,
        }
    }
}

/// A sample of the keys that matter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Keys {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub esc: bool,
}

/// How long modifier+Esc must be held to quit. Long enough that no game
/// input does it by accident.
pub const QUIT_HOLD_S: f64 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hold {
    Idle,
    /// Fraction of the hold completed, `[0, 1)`.
    Holding(f32),
    Quit,
}

/// Tracks one continuous hold of the quit combination.
#[derive(Clone, Copy, Debug, Default)]
pub struct QuitHold {
    since: Option<f64>,
}

impl QuitHold {
    /// Feed the current time (seconds, any monotonic origin) and whether the
    /// combination is held. Releasing at any point cancels.
    pub fn update(&mut self, now_s: f64, held: bool) -> Hold {
        if !held {
            self.since = None;
            return Hold::Idle;
        }
        let since = *self.since.get_or_insert(now_s);
        let progress = (now_s - since) / QUIT_HOLD_S;
        if progress >= 1.0 { Hold::Quit } else { Hold::Holding(progress.max(0.0) as f32) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifiers_round_trip_and_cycle() {
        for m in ALL {
            assert_eq!(Modifier::from_key(m.key()), Some(m));
        }
        assert_eq!(Modifier::from_key("hyper"), None);
        assert_eq!(Modifier::Shift.step(1), Modifier::CtrlShift);
        assert_eq!(Modifier::Shift.step(-1), Modifier::Alt);
    }

    #[test]
    fn ctrl_shift_needs_both() {
        let shift = Keys { shift: true, ..Keys::default() };
        let both = Keys { shift: true, ctrl: true, ..Keys::default() };
        assert!(Modifier::Shift.held(&shift));
        assert!(Modifier::Shift.held(&both));
        assert!(!Modifier::CtrlShift.held(&shift));
        assert!(Modifier::CtrlShift.held(&both));
        assert!(!Modifier::Alt.held(&both));
    }

    #[test]
    fn hold_completes_after_three_seconds() {
        let mut h = QuitHold::default();
        assert_eq!(h.update(10.0, false), Hold::Idle);
        assert_eq!(h.update(10.0, true), Hold::Holding(0.0));
        assert_eq!(h.update(11.5, true), Hold::Holding(0.5));
        assert_eq!(h.update(13.0, true), Hold::Quit);
    }

    #[test]
    fn releasing_cancels_and_restarts() {
        let mut h = QuitHold::default();
        h.update(0.0, true);
        h.update(2.9, true);
        assert_eq!(h.update(2.95, false), Hold::Idle);
        assert_eq!(h.update(3.0, true), Hold::Holding(0.0));
        assert!(matches!(h.update(5.9, true), Hold::Holding(p) if p < 1.0));
    }
}
