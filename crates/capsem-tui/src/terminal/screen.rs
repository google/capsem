//! One session's screen, rebuilt from the display updates the host sends.
//!
//! The host and the web app also keep the link each cell belongs to, so a link
//! that an application wrapped by hand still opens whole.

use std::ops::Range;

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Config, MIN_COLUMNS};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor};
use alacritty_terminal::Term;
use capsem_sdk::models::stream as protocol;

use super::{push_screen_text, trim_terminal_line, TerminalColor, TerminalLine, TerminalStyle};

/// What a link in a guest may ask this terminal to open.
const LINK_SCHEMES: [&str; 3] = ["http://", "https://", "mailto:"];

/// A cell of a link, counted from the top left of the visible rows.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinkedCell {
    pub row: u16,
    pub col: u16,
    pub width: u16,
    /// Cells with the same id are one link, across rows.
    pub id: String,
    pub uri: String,
}

pub(super) struct Screen {
    term: Term<VoidListener>,
    parser: Processor,
}

struct Size {
    rows: usize,
    cols: usize,
}

impl Size {
    fn new(rows: u16, cols: u16) -> Self {
        Self {
            rows: usize::from(rows).max(1),
            cols: usize::from(cols).max(MIN_COLUMNS),
        }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

impl Default for Screen {
    fn default() -> Self {
        Self::new(24, 80)
    }
}

impl Screen {
    fn new(rows: u16, cols: u16) -> Self {
        // The host keeps the history; this is only what is on screen.
        let config = Config {
            scrolling_history: 0,
            ..Config::default()
        };
        Self {
            term: Term::new(config, &Size::new(rows, cols), VoidListener),
            parser: Processor::new(),
        }
    }

    pub(super) fn start_update(&mut self, state: &protocol::TerminalState) {
        if state.reset {
            *self = Self::new(state.rows, state.cols);
        } else {
            self.term.resize(Size::new(state.rows, state.cols));
        }
    }

    pub(super) fn process(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
    }

    pub(super) fn visible_rows(&self, height: usize) -> Range<usize> {
        let rows = self.term.screen_lines();
        rows.saturating_sub(height)..rows
    }

    fn cells(&self, row: usize) -> impl Iterator<Item = (usize, &Cell)> {
        let row = &self.term.grid()[Line(i32::try_from(row).unwrap_or(i32::MAX))];
        (0..self.term.columns())
            .map(move |col| (col, &row[Column(col)]))
            .filter(|(_, cell)| !cell.flags.contains(Flags::WIDE_CHAR_SPACER))
    }

    pub(super) fn line(&self, row: usize) -> TerminalLine {
        let mut line = TerminalLine::default();
        let mut text = String::new();
        for (_, cell) in self.cells(row) {
            text.clear();
            text.push(if cell.c == '\t' { ' ' } else { cell.c });
            text.extend(cell.zerowidth().into_iter().flatten());
            push_screen_text(&mut line, &text, style(cell));
        }
        trim_terminal_line(&mut line);
        line
    }

    pub(super) fn links(&self, height: usize) -> Vec<LinkedCell> {
        let mut links = Vec::new();
        for (shown, row) in self.visible_rows(height).enumerate() {
            for (col, cell) in self.cells(row) {
                let Some(link) = cell.hyperlink().filter(|link| may_open(link.uri())) else {
                    continue;
                };
                let (Ok(row), Ok(col)) = (u16::try_from(shown), u16::try_from(col)) else {
                    continue;
                };
                links.push(LinkedCell {
                    row,
                    col,
                    width: if cell.flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 },
                    id: link
                        .id()
                        .chars()
                        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                        .take(64)
                        .collect(),
                    uri: link.uri().to_owned(),
                });
            }
        }
        links
    }
}

/// The address goes into this terminal's own control sequence.
fn may_open(uri: &str) -> bool {
    let scheme = |allowed: &str| {
        uri.get(..allowed.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(allowed))
    };
    LINK_SCHEMES.iter().any(|allowed| scheme(allowed)) && !uri.chars().any(char::is_control)
}

fn style(cell: &Cell) -> TerminalStyle {
    TerminalStyle {
        fg: color(cell.fg),
        bg: color(cell.bg),
        bold: cell.flags.contains(Flags::BOLD),
        dim: cell.flags.contains(Flags::DIM),
        italic: cell.flags.contains(Flags::ITALIC),
        underline: cell.flags.intersects(Flags::ALL_UNDERLINES),
        inverse: cell.flags.contains(Flags::INVERSE),
    }
}

fn color(color: Color) -> TerminalColor {
    match color {
        Color::Indexed(index) => TerminalColor::Indexed(index),
        Color::Spec(rgb) => TerminalColor::Rgb(rgb.r, rgb.g, rgb.b),
        Color::Named(name) if (name as usize) < 16 => TerminalColor::Indexed(name as u8),
        Color::Named(name)
            if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&(name as usize)) =>
        {
            TerminalColor::Indexed((name as usize - NamedColor::DimBlack as usize) as u8)
        }
        Color::Named(_) => TerminalColor::Default,
    }
}
