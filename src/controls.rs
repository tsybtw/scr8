//! Mouse buttons and keys that work while the screen is frozen: dragging out
//! an area, taking the shot, saving, cancelling. The user can change them.

use eframe::egui::{Key, PointerButton};
use serde::{Deserialize, Serialize};

use crate::hotkey;

/// A mouse button or a key, without modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Mouse(Button),
    /// The key's label, as used by [`crate::hotkey::Hotkey`], or [`ESC`].
    Key(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
    /// The side buttons ("back" and "forward").
    X1,
    X2,
}

const BUTTONS: [(Button, PointerButton, &str); 5] = [
    (Button::Left, PointerButton::Primary, "Mouse left"),
    (Button::Right, PointerButton::Secondary, "Mouse right"),
    (Button::Middle, PointerButton::Middle, "Mouse middle"),
    (Button::X1, PointerButton::Extra1, "Mouse 4"),
    (Button::X2, PointerButton::Extra2, "Mouse 5"),
];

const ESC: &str = "Esc";

impl Trigger {
    pub const LEFT: Self = Self::Mouse(Button::Left);
    pub const ESC: Self = Self::Key(ESC);

    pub fn from_button(button: PointerButton) -> Option<Self> {
        let found = BUTTONS.iter().find(|b| b.1 == button)?;
        Some(Self::Mouse(found.0))
    }

    pub fn from_key(key: Key) -> Option<Self> {
        if key == Key::Escape {
            return Some(Self::ESC);
        }
        hotkey::key_label(key).map(Self::Key)
    }

    /// Shown to the user and written to the settings file.
    pub fn label(self) -> &'static str {
        match self {
            Self::Mouse(button) => BUTTONS.iter().find(|b| b.0 == button).map_or("", |b| b.2),
            Self::Key(label) => label,
        }
    }

    fn from_label(label: &str) -> Option<Self> {
        if label == ESC {
            return Some(Self::ESC);
        }
        BUTTONS
            .iter()
            .find(|b| b.2 == label)
            .map(|b| Self::Mouse(b.0))
            .or_else(|| hotkey::known_label(label).map(Self::Key))
    }
}

/// What a trigger does while the screen is frozen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    /// Held while dragging out an area.
    Drag,
    /// Takes a free-area shot.
    Shoot,
    /// Saves the area of a bind being edited.
    Save,
    /// Closes the frozen screen. Esc always does too.
    Cancel,
}

impl Control {
    pub const ALL: [Control; 4] = [Self::Drag, Self::Shoot, Self::Save, Self::Cancel];

    pub fn label(self) -> &'static str {
        match self {
            Self::Drag => "Select area",
            Self::Shoot => "Take screenshot",
            Self::Save => "Save area",
            Self::Cancel => "Cancel",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Drag => "Hold it and move the mouse",
            Self::Shoot => "Free-area binds: press it while still holding the one above",
            Self::Save => "When you select or edit the area of a bind",
            Self::Cancel => "Closes the frozen screen; Esc always works too",
        }
    }

    /// Shoot and Save never work at the same time, so they may be the same.
    fn may_share(self, other: Self) -> bool {
        self == other
            || matches!(
                (self, other),
                (Self::Shoot, Self::Save) | (Self::Save, Self::Shoot)
            )
    }
}

/// Always free of clashes: see [`Controls::set`].
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(from = "Stored", into = "Stored")]
pub struct Controls {
    /// In the order of [`Control::ALL`].
    triggers: [Trigger; 4],
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            triggers: [
                Trigger::LEFT,
                Trigger::Mouse(Button::Right),
                Trigger::Key("Enter"),
                Trigger::ESC,
            ],
        }
    }
}

impl Controls {
    pub fn get(&self, control: Control) -> Trigger {
        self.triggers[control as usize]
    }

    /// Assigns `trigger`. A control that already used it gets the old one of
    /// `control` instead, so two of them can be swapped in one go. If that
    /// can't work, nothing changes and the control in the way is returned.
    pub fn set(&mut self, control: Control, trigger: Trigger) -> Result<(), Control> {
        let old = self.get(control);
        let mut new = *self;
        new.triggers[control as usize] = trigger;
        let mut in_the_way = Control::Cancel;
        for other in Control::ALL {
            if !control.may_share(other) && self.get(other) == trigger {
                new.triggers[other as usize] = old;
                in_the_way = other;
            }
        }
        if !new.is_valid() {
            return Err(in_the_way);
        }
        *self = new;
        Ok(())
    }

    /// Whether some control is the key with this label.
    pub fn uses_key(&self, label: &str) -> bool {
        self.triggers
            .iter()
            .any(|t| matches!(t, Trigger::Key(l) if *l == label))
    }

    fn is_valid(&self) -> bool {
        Control::ALL.iter().all(|&a| {
            (a == Control::Cancel || self.get(a) != Trigger::ESC)
                && Control::ALL
                    .iter()
                    .all(|&b| a.may_share(b) || self.get(a) != self.get(b))
        })
    }
}

/// How [`Controls`] look in the settings file. Labels rather than enums, so
/// one that isn't known only loses that setting and not the whole file.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Stored {
    drag: String,
    shoot: String,
    save: String,
    cancel: String,
}

impl From<Stored> for Controls {
    fn from(s: Stored) -> Self {
        let mut c = Self::default();
        for (trigger, label) in c
            .triggers
            .iter_mut()
            .zip([&s.drag, &s.shoot, &s.save, &s.cancel])
        {
            *trigger = Trigger::from_label(label).unwrap_or(*trigger);
        }
        if c.is_valid() { c } else { Self::default() }
    }
}

impl From<Controls> for Stored {
    fn from(c: Controls) -> Self {
        let label = |control| c.get(control).label().to_owned();
        Self {
            drag: label(Control::Drag),
            shoot: label(Control::Shoot),
            save: label(Control::Save),
            cancel: label(Control::Cancel),
        }
    }
}

/// The key at a place on the keyboard, whatever the layout: `scan` is the
/// hardware scan code of a Windows key message. Matches what the settings
/// window records, where the number pad counts as the plain keys too.
#[cfg(windows)]
pub fn key_from_scan(scan: u8, extended: bool) -> Option<Trigger> {
    let label = if extended {
        match scan {
            0x1C => "Enter",
            0x35 => "/",
            0x47 => "Home",
            0x48 => "Up",
            0x49 => "PageUp",
            0x4B => "Left",
            0x4D => "Right",
            0x4F => "End",
            0x50 => "Down",
            0x51 => "PageDown",
            0x52 => "Insert",
            0x53 => "Delete",
            _ => return None,
        }
    } else {
        /// Runs of neighbouring codes, from the first one.
        const RUNS: [(u8, &[&str]); 9] = [
            (
                0x01,
                &[
                    ESC,
                    "1",
                    "2",
                    "3",
                    "4",
                    "5",
                    "6",
                    "7",
                    "8",
                    "9",
                    "0",
                    "-",
                    "=",
                    "Backspace",
                    "Tab",
                    "Q",
                    "W",
                    "E",
                    "R",
                    "T",
                    "Y",
                    "U",
                    "I",
                    "O",
                    "P",
                    "[",
                    "]",
                    "Enter",
                ],
            ),
            (
                0x1E,
                &["A", "S", "D", "F", "G", "H", "J", "K", "L", ";", "'", "`"],
            ),
            (
                0x2B,
                &["\\", "Z", "X", "C", "V", "B", "N", "M", ",", ".", "/"],
            ),
            (0x39, &["Space"]),
            (
                0x3B,
                &["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10"],
            ),
            (0x47, &["7", "8", "9", "-", "4", "5", "6"]),
            (0x4F, &["1", "2", "3", "0"]),
            (0x57, &["F11", "F12"]),
            (
                0x64,
                &["F13", "F14", "F15", "F16", "F17", "F18", "F19", "F20"],
            ),
        ];
        RUNS.iter()
            .find_map(|(first, labels)| labels.get(scan.checked_sub(*first)? as usize))?
    };
    Some(Trigger::Key(label))
}

/// The same for a virtual key code.
#[cfg(windows)]
pub fn key_from_virtual(vk: u16) -> Option<Trigger> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC_EX) };
    // For these Windows gives the number pad's codes.
    let navigation = matches!(vk, VK_PRIOR..=VK_DOWN | VK_INSERT | VK_DELETE);
    key_from_scan(scan as u8, navigation || scan >> 8 == 0xE0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RIGHT: Trigger = Trigger::Mouse(Button::Right);

    #[test]
    fn taking_a_used_trigger_swaps_the_two() {
        let mut c = Controls::default();
        assert_eq!(c.set(Control::Drag, RIGHT), Ok(()));
        assert_eq!(c.get(Control::Drag), RIGHT);
        assert_eq!(c.get(Control::Shoot), Trigger::LEFT);
    }

    #[test]
    fn shoot_and_save_may_be_the_same() {
        let mut c = Controls::default();
        assert_eq!(c.set(Control::Shoot, Trigger::Key("Enter")), Ok(()));
        assert_eq!(c.get(Control::Save), Trigger::Key("Enter"));
        // Drag can't get "Enter" in return now: Save has it as well.
        let before = c;
        assert_eq!(c.set(Control::Shoot, Trigger::LEFT), Err(Control::Drag));
        assert_eq!(c, before);
        // Taking it for Drag moves both of them.
        assert_eq!(c.set(Control::Drag, Trigger::Key("Enter")), Ok(()));
        assert_eq!(c.get(Control::Shoot), Trigger::LEFT);
        assert_eq!(c.get(Control::Save), Trigger::LEFT);
    }

    #[test]
    fn esc_only_cancels() {
        let mut c = Controls::default();
        assert_eq!(c.set(Control::Save, Trigger::ESC), Err(Control::Cancel));
        assert_eq!(c.set(Control::Cancel, RIGHT), Err(Control::Shoot));
        assert_eq!(c, Controls::default());
        assert_eq!(c.set(Control::Cancel, Trigger::Key("Q")), Ok(()));
        assert_eq!(c.set(Control::Cancel, Trigger::ESC), Ok(()));
    }

    #[test]
    fn settings_survive_the_file_and_bad_values() {
        let mut c = Controls::default();
        c.set(Control::Drag, Trigger::Key("Space")).unwrap();
        c.set(Control::Shoot, Trigger::Mouse(Button::X1)).unwrap();
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<Controls>(&json).unwrap(), c);

        let load = |s| serde_json::from_str::<Controls>(s).unwrap();
        let odd = load(r#"{"drag":"Mouse 99","shoot":"Space"}"#);
        assert_eq!(odd.get(Control::Drag), Trigger::LEFT);
        assert_eq!(odd.get(Control::Shoot), Trigger::Key("Space"));
        let clash = load(r#"{"drag":"Space","cancel":"Space"}"#);
        assert_eq!(clash, Controls::default());
    }

    #[cfg(windows)]
    #[test]
    fn every_key_has_a_scan_code() {
        let found: Vec<Trigger> = (0..=0x7F)
            .flat_map(|s| [key_from_scan(s, false), key_from_scan(s, true)])
            .flatten()
            .collect();
        for label in hotkey::labels() {
            assert!(found.contains(&Trigger::Key(label)), "{label}");
        }
        for t in found {
            assert_eq!(Trigger::from_label(t.label()), Some(t));
        }
    }

    /// Our table against the scan codes Windows has for some keys.
    #[cfg(windows)]
    #[test]
    fn scan_codes_match_windows() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
        for (vk, label) in [
            (VK_ESCAPE, "Esc"),
            (VK_RETURN, "Enter"),
            (VK_SPACE, "Space"),
            (VK_TAB, "Tab"),
            (VK_BACK, "Backspace"),
            (VK_F1, "F1"),
            (VK_F10, "F10"),
            (VK_F11, "F11"),
            (VK_F13, "F13"),
            (VK_F20, "F20"),
            (VK_HOME, "Home"),
            (VK_DELETE, "Delete"),
            (VK_LEFT, "Left"),
            (VK_NEXT, "PageDown"),
            (VK_NUMPAD0, "0"),
            (VK_NUMPAD5, "5"),
            (VK_SUBTRACT, "-"),
        ] {
            assert_eq!(key_from_virtual(vk), Some(Trigger::Key(label)), "{vk:#x}");
        }
    }
}
