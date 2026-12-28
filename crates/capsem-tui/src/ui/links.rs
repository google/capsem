//! Links in the terminal view.
use std::num::NonZeroU16;

use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::layout::Rect;

use crate::terminal::LinkedCell;

/// Give each cell of a link its own link sequence: only cells that change are
/// drawn, in any order. Something drawn on top replaces it with the text.
pub(super) fn draw(buffer: &mut Buffer, area: Rect, links: &[LinkedCell]) {
    for link in links {
        let position = (area.x.saturating_add(link.col), area.y.saturating_add(link.row));
        if !area.contains(position.into()) {
            continue;
        }
        let (Some(cell), Some(width)) = (buffer.cell_mut(position), NonZeroU16::new(link.width)) else {
            continue;
        };
        let text = format!(
            "\x1b]8;id={};{}\x1b\\{}\x1b]8;;\x1b\\",
            link.id,
            link.uri,
            cell.symbol()
        );
        cell.set_symbol(&text)
            .set_diff_option(CellDiffOption::ForcedWidth(width));
    }
}
