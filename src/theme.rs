//! Colours of the split view design.

use ratatui::style::{Color, Modifier};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::OnceLock;

pub struct Theme {
    pub background: Color,
    pub text: Color,
    pub dim: Color,
    pub rule: Color,
    pub selected: Color,
    pub selected_dim: Color,
    pub attention: Color,
    pub working: Color,
    pub done: Color,
    pub failed: Color,
    pub merged: Color,
    pub waiting: Color,
    pub waiting_text: Color,
    pub broken: Color,
    pub broken_text: Color,
    pub field: Color,
    /// What sets marked text apart where there are no colours.
    pub marked: Modifier,
}

pub fn theme() -> &'static Theme {
    static THEME: OnceLock<Theme> = OnceLock::new();
    THEME.get_or_init(|| {
        let full = std::env::var("COLORTERM").is_ok_and(|v| v == "truecolor" || v == "24bit");
        // Without colours, crossterm would write empty codes, and those also end bold text.
        let none = std::env::var("NO_COLOR").is_ok_and(|v| !v.is_empty());
        let c = |rgb: u32| {
            if none {
                Color::Reset
            } else if full {
                Color::from_u32(rgb)
            } else {
                Color::Indexed(nearest(rgb))
            }
        };
        Theme {
            background: c(0x10161f),
            text: c(0xd5dde8),
            dim: c(0x8a99ad),
            rule: c(0x33435a),
            selected: c(0x22314a),
            selected_dim: c(0xa9b8cc),
            attention: c(0xffc45c),
            working: c(0x6cb8ff),
            done: c(0x7fd6a4),
            failed: c(0xff8b7e),
            merged: c(0xc3a6ff),
            waiting: c(0x3a2f16),
            waiting_text: c(0xf3e3c0),
            broken: c(0x3a1f1f),
            broken_text: c(0xf5d9d5),
            field: c(0x1a2434),
            marked: if none { Modifier::REVERSED } else { Modifier::empty() },
        }
    })
}

/// A colour moved towards the background, by so many percent.
pub fn fade(color: Color, percent: u32) -> Color {
    let mix = |from: [u8; 3], to: [u8; 3]| {
        let part = |i: usize| (from[i] as u32 * (100 - percent) + to[i] as u32 * percent) / 100;
        part(0) << 16 | part(1) << 8 | part(2)
    };
    match (color, theme().background) {
        (Color::Rgb(r, g, b), Color::Rgb(to_r, to_g, to_b)) => {
            Color::from_u32(mix([r, g, b], [to_r, to_g, to_b]))
        }
        (Color::Indexed(from), Color::Indexed(to)) if from >= 16 && to >= 16 => {
            // Searching the palette for every character of every frame would keep a processor busy.
            thread_local! {
                static FADED: RefCell<HashMap<(u8, u8, u32), u8>> = RefCell::default();
            }
            let find = || nearest(mix(indexed(from), indexed(to)));
            let faded = FADED.with_borrow_mut(|known| *known.entry((from, to, percent)).or_insert_with(find));
            Color::Indexed(faded)
        }
        _ => color,
    }
}

/// What a colour of the 256-colour palette looks like. The first 16 are up to the terminal.
fn indexed(i: u8) -> [u8; 3] {
    let level = |n: u8| if n == 0 { 0 } else { 55 + 40 * n };
    let n = i - 16;
    if n < 216 { [level(n / 36), level(n / 6 % 6), level(n % 6)] } else { [8 + 10 * (n - 216); 3] }
}

/// Closest colour of the 256-colour palette, for terminals such as older macOS Terminal
/// versions that cannot show 24-bit colour.
fn nearest(rgb: u32) -> u8 {
    let want = [(rgb >> 16) & 255, (rgb >> 8) & 255, rgb & 255].map(|v| v as i32);
    let distance = |have: [i32; 3]| (0..3).map(|i| (want[i] - have[i]).pow(2)).sum::<i32>();
    let level = |n: i32| if n == 0 { 0 } else { 55 + 40 * n };
    (16..=255u8)
        .min_by_key(|&i| {
            let n = i as i32 - 16;
            distance(if n < 216 {
                [level(n / 36), level(n / 6 % 6), level(n % 6)]
            } else {
                [8 + 10 * (n - 216); 3]
            })
        })
        .unwrap_or(16)
}

#[cfg(test)]
mod tests {
    #[test]
    fn nearest_palette_colour() {
        assert_eq!(super::nearest(0xffffff), 231);
        assert_eq!(super::nearest(0xff0000), 196);
        assert_eq!(super::nearest(0x080808), 232);
    }

    #[test]
    fn palette_colours_are_their_own_nearest() {
        for i in [17, 110, 188, 232, 255] {
            let [r, g, b] = super::indexed(i).map(u32::from);
            assert_eq!(super::nearest(r << 16 | g << 8 | b), i);
        }
    }
}
