//! Shows which side of the screen the keys go to.

use crate::app::{App, Dialog};
use crate::theme::{fade, theme};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Span;

/// How far each side fades while the keys go to the other one, in percent. The right side fades
/// less: it shows what is selected in the list, to read while you go through it.
const LIST_FADES: u32 = 40;
const RIGHT_FADES: u32 = 30;
/// Grey text fades less, because it is hard to read already. This keeps a contrast of 4.5.
const GREY_FADES: u32 = 18;

/// Whether the keys go to the right side. What you type there counts too.
pub fn on_right(app: &App) -> bool {
    match app.dialog {
        Dialog::None => app.reading || app.asking,
        Dialog::Stop { .. } | Dialog::Remove(_) | Dialog::ConfirmMove { .. } => app.reading,
        _ => true,
    }
}

/// Draws the line between the sides, at the column `split`, and frames the active side with it.
/// The lines are heavy as well, for those who cannot tell the colours apart.
pub fn draw(frame: &mut Frame, app: &App, split: u16) {
    let t = theme();
    let (width, bottom) = (frame.area().width, frame.area().height - 2);
    let right = on_right(app);
    let style = Style::new().fg(t.working);
    let (from, to, above, below) =
        if right { (split + 1, width, "┲", "┺") } else { (0, split, "┱", "┹") };
    for y in 1..=bottom {
        let line = match y {
            1 => above,
            _ if y == bottom => below,
            _ => "┃",
        };
        frame.render_widget(Span::styled(line, style), Rect::new(split, y, 1, 1));
    }
    let line = "━".repeat((to - from) as usize);
    for y in [1, bottom] {
        frame.render_widget(Span::styled(line.as_str(), style), Rect::new(from, y, to - from, 1));
    }
    let (idle, percent) = if right {
        (Rect::new(0, 2, split, bottom - 2), LIST_FADES)
    } else {
        (Rect::new(split + 1, 2, width - split - 1, bottom - 2), RIGHT_FADES)
    };
    for at in idle.positions() {
        let cell = &mut frame.buffer_mut()[at];
        // An agent that needs you and the words that a search found stand out from anywhere.
        if cell.bg == t.attention {
            continue;
        }
        if cell.fg != t.attention {
            let grey = cell.fg == t.dim || cell.fg == t.selected_dim;
            cell.fg = fade(cell.fg, if grey && cell.symbol() != "▌" { GREY_FADES } else { percent });
        }
        cell.bg = fade(cell.bg, percent);
    }
}
