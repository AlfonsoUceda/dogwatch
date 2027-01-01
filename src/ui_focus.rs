//! Shows which side of the screen the keys go to.

use crate::app::{App, Dialog};
use crate::theme::{fade, theme};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Span;

/// How far the list fades while the keys go to the right side, in percent. Names stay easy
/// to read at this much.
const FADED: u32 = 40;

/// Whether the keys go to the right side. What you type there counts too.
pub fn on_right(app: &App) -> bool {
    match app.dialog {
        Dialog::None => app.reading || app.asking,
        Dialog::Stop { .. } | Dialog::ConfirmMove { .. } => app.reading,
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
    if !right {
        // The right side shows what is selected in the list, to read while you go through it.
        return;
    }
    for at in Rect::new(0, 2, split, bottom - 2).positions() {
        let cell = &mut frame.buffer_mut()[at];
        // An agent that needs you stands out from anywhere.
        if cell.fg != t.attention {
            cell.fg = fade(cell.fg, FADED);
        }
        cell.bg = fade(cell.bg, FADED);
    }
}
