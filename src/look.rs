//! Shared look of the area picker, so the GDI version on Windows and the
//! egui version on macOS match. Sizes are in points (scaled by the display).

pub type Rgb = (u8, u8, u8);

pub const ACCENT: Rgb = (64, 156, 255);
/// Black over everything outside the selection.
pub const DIM_ALPHA: u8 = 140;
pub const BORDER: f32 = 1.5;
pub const HANDLE: f32 = 8.0;

/// Size label and hint: white text on translucent black.
pub const BADGE_FONT: f32 = 14.0;
pub const BADGE_ALPHA: u8 = 200;
pub const BADGE_PAD: (f32, f32) = (6.0, 3.0);
pub const BADGE_RADIUS: f32 = 4.0;
pub const BADGE_GAP: f32 = 6.0;
pub const HINT_TOP: f32 = 40.0;

/// Save / Esc buttons in a small panel under the selection.
pub const BUTTON_FONT: f32 = 13.0;
pub const PANEL_FILL: Rgb = (27, 27, 27);
pub const PANEL_STROKE: Rgb = (60, 60, 60);
pub const PANEL_RADIUS: f32 = 6.0;
pub const PANEL_PAD: f32 = 6.0;
pub const PANEL_GAP: f32 = 8.0;
pub const BUTTON_FILL: Rgb = (60, 60, 60);
pub const BUTTON_FILL_HOVER: Rgb = (70, 70, 70);
pub const BUTTON_TEXT: Rgb = (180, 180, 180);
pub const BUTTON_TEXT_HOVER: Rgb = (240, 240, 240);
pub const BUTTON_RADIUS: f32 = 3.0;
pub const BUTTON_PAD: (f32, f32) = (8.0, 4.0);
pub const BUTTON_GAP: f32 = 6.0;

pub const SAVE_ICON: &str = "✔";
pub const SAVE_LABEL: &str = "Save  (Enter)";
pub const CANCEL_ICON: &str = "✖";
pub const CANCEL_LABEL: &str = "Esc";
pub const HINT: &str = "Drag to select an area  ·  Enter to save  ·  Esc to cancel";

// ---------------------------------------------------------------------------
// Free-area shots: the card that teaches the two-button gesture

pub const HINT_COLOR: Rgb = (255, 255, 255);
pub const WEAK: Rgb = (170, 170, 170);
/// The button to press now, and words that must not be missed.
pub const CALL: Rgb = (255, 170, 40);
pub const DONE: Rgb = (110, 210, 130);
pub const CARD_PAD: (f32, f32) = (12.0, 9.0);
pub const CARD_ROW_GAP: f32 = 7.0;
pub const CARD_ALPHA: u8 = 225;
pub const CARD_RADIUS: f32 = 8.0;
pub const MOUSE_SIZE: (f32, f32) = (20.0, 28.0);
pub const MOUSE_GAP: f32 = 10.0;

/// Where the user is in a free-area shot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ShotStep {
    /// Nothing selected yet.
    Start,
    /// The left button was let go before the right one was clicked.
    Dropped,
    /// Dragging with the left button held.
    Dragging,
    /// Confirmed; waiting for the buttons to be released.
    Done,
}

/// Mouse picture of a card row: which buttons are lit, and how.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mouse {
    /// Left button to be pressed.
    PressLeft,
    /// Left held, right to be clicked.
    HoldLeftClickRight,
}

impl Mouse {
    #[cfg(any(test, not(windows)))]
    pub const ALL: [Mouse; 2] = [Self::PressLeft, Self::HoldLeftClickRight];

    fn buttons(self) -> (Option<Rgb>, Option<Rgb>) {
        match self {
            Self::PressLeft => (Some(CALL), None),
            Self::HoldLeftClickRight => (Some(ACCENT), Some(CALL)),
        }
    }

    /// Premultiplied RGBA pixels of the picture, `w` × `h`.
    pub fn pixels(self, w: usize, h: usize) -> Vec<u8> {
        /// Samples per pixel along each side.
        const N: usize = 4;
        let (left, right) = self.buttons();
        // In units of the picture's width.
        let aspect = h as f32 / w.max(1) as f32;
        let color_at = |x: f32, y: f32| -> Option<Rgb> {
            // A capsule standing upright.
            let cy = y.clamp(0.5, (aspect - 0.5).max(0.5));
            let depth = 0.5 - ((x - 0.5).powi(2) + (y - cy).powi(2)).sqrt();
            let line = 0.075;
            let split = aspect * 0.45;
            if depth < 0.0 {
                None
            } else if depth < line
                || (y - split).abs() < line / 2.0
                || (y < split && (x - 0.5).abs() < line / 2.0)
            {
                Some(HINT_COLOR)
            } else if y < split {
                (if x < 0.5 { left } else { right }).or(Some(PANEL_FILL))
            } else {
                Some(PANEL_FILL)
            }
        };
        let mut out = Vec::with_capacity(w * h * 4);
        for py in 0..h {
            for px in 0..w {
                let mut sum = [0u32; 4];
                for i in 0..N * N {
                    let at =
                        |p: usize, s: usize| (p as f32 + (s as f32 + 0.5) / N as f32) / w as f32;
                    if let Some(c) = color_at(at(px, i % N), at(py, i / N)) {
                        for (s, v) in sum.iter_mut().zip([c.0, c.1, c.2, 255]) {
                            *s += v as u32;
                        }
                    }
                }
                out.extend(sum.map(|s| (s / (N * N) as u32) as u8));
            }
        }
        out
    }
}

pub struct CardRow {
    pub mouse: Option<Mouse>,
    pub text: &'static str,
    pub color: Rgb,
}

const fn row(mouse: Option<Mouse>, text: &'static str, color: Rgb) -> CardRow {
    CardRow { mouse, text, color }
}

const PRESS: CardRow = row(
    Some(Mouse::PressLeft),
    "1.  Hold the LEFT button and drag over the area",
    HINT_COLOR,
);
const CLICK: CardRow = row(
    Some(Mouse::HoldLeftClickRight),
    "2.  Still holding left, click the RIGHT button to save",
    HINT_COLOR,
);
const RULES: CardRow = row(
    None,
    "Letting go of left clears the area  ·  Esc to cancel",
    WEAK,
);

/// The card's lines for each step.
pub fn shot_card(step: ShotStep) -> &'static [CardRow] {
    const START: &[CardRow] = &[PRESS, CLICK, RULES];
    const DROPPED: &[CardRow] = &[
        row(
            None,
            "Not saved: left was released before the right click",
            CALL,
        ),
        PRESS,
        CLICK,
        RULES,
    ];
    const DRAGGING: &[CardRow] = &[
        row(
            Some(Mouse::HoldLeftClickRight),
            "Keep holding left and click RIGHT to save",
            HINT_COLOR,
        ),
        RULES,
    ];
    const DONE_ROWS: &[CardRow] = &[row(None, "Captured", DONE)];
    match step {
        ShotStep::Start => START,
        ShotStep::Dropped => DROPPED,
        ShotStep::Dragging => DRAGGING,
        ShotStep::Done => DONE_ROWS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_picture_lights_the_right_buttons() {
        let (w, h) = (40, 56);
        for m in Mouse::ALL {
            let px = m.pixels(w, h);
            assert_eq!(px.len(), w * h * 4);
            let at = |x: usize, y: usize| {
                let i = (y * w + x) * 4;
                (px[i], px[i + 1], px[i + 2])
            };
            let (left, right) = m.buttons();
            assert_eq!(at(w / 4, h / 4), left.unwrap_or(PANEL_FILL));
            assert_eq!(at(3 * w / 4, h / 4), right.unwrap_or(PANEL_FILL));
            // Transparent corners.
            assert_eq!(px[3], 0);
        }
    }
}
