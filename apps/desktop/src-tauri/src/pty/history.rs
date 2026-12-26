//! One terminal's screen and history while its shell runs.
//!
//! `History` reads the same bytes as the view and can write them back as
//! escape sequences: written to an empty xterm.js of the same size, a snapshot
//! leaves it as if it had read every byte. `alacritty_terminal` keeps the
//! cells. `Screen` overrides it wherever xterm.js, which the user sees, does
//! something else. Nothing here answers the program: xterm.js does.

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::{Cursor, Dimensions, Grid};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags, Hyperlink};
use alacritty_terminal::term::{Config, Osc52, Term, TermMode};
use alacritty_terminal::vte::ansi::{
    Attr, CharsetIndex, ClearMode, Color, CursorShape, CursorStyle, Handler,
    Hyperlink as VteHyperlink, LineClearMode, Mode, NamedColor, NamedMode, NamedPrivateMode,
    PrivateMode, Processor, Rgb, StandardCharset, TabulationClearMode, Timeout,
};
use std::collections::BTreeSet;
use std::io::Write;

/// The most history one terminal keeps: about 30 MB at 120 columns.
pub const MAX_LINES: usize = 10_000;
/// The longest escape sequence kept. The rest of a longer one is skipped, here
/// and by a view that attaches inside it.
const MAX_SEQUENCE: usize = 64 * 1024;

/// Characters that take two columns by `unicode-width` and one by the
/// Unicode 11 tables xterm.js uses.
const NARROW: &[(u32, u32)] = &[
    (0x17a4, 0x17a4),
    (0x2630, 0x2637),
    (0x268a, 0x268f),
    (0x2ffc, 0x2fff),
    (0x31bb, 0x31bf),
    (0x31e4, 0x31e5),
    (0x31ef, 0x31ef),
    (0x4dc0, 0x4dff),
    (0x16ff2, 0x16ff6),
    (0x187f8, 0x187ff),
    (0x18af3, 0x18cda),
    (0x18cff, 0x18d20),
    (0x18d80, 0x18df2),
    (0x18e00, 0x19191),
    (0x191a0, 0x191d2),
    (0x1aff0, 0x1aff3),
    (0x1aff5, 0x1affb),
    (0x1affd, 0x1affe),
    (0x1b11f, 0x1b128),
    (0x1b132, 0x1b132),
    (0x1b155, 0x1b155),
    (0x1b168, 0x1b168),
    (0x1d300, 0x1d356),
    (0x1d360, 0x1d376),
    (0x1f1ae, 0x1f1ae),
    (0x1f6d6, 0x1f6d9),
    (0x1f6dc, 0x1f6df),
    (0x1f6fb, 0x1f6fc),
    (0x1f7da, 0x1f7da),
    (0x1f7f0, 0x1f7f0),
    (0x1f90c, 0x1f90c),
    (0x1f972, 0x1f972),
    (0x1f977, 0x1f979),
    (0x1f9a3, 0x1f9a4),
    (0x1f9ab, 0x1f9ad),
    (0x1f9cb, 0x1f9cc),
    (0x1fa74, 0x1fa77),
    (0x1fa7b, 0x1fa7c),
    (0x1fa83, 0x1fa8f),
    (0x1fa96, 0x1fac6),
    (0x1fac8, 0x1fac8),
    (0x1facc, 0x1fadd),
    (0x1fadf, 0x1faeb),
    (0x1faef, 0x1fafa),
];

const LINE_WRAP: u16 = 7;
const SHOW_CURSOR: u16 = 25;
const ORIGIN: u16 = 6;
const APP_KEYPAD: u16 = 66;
const SYNC_UPDATE: u16 = 2026;
/// Each of these replaces the one before it.
const MOUSE_PROTOCOLS: &[u16] = &[9, 1000, 1002, 1003];
const MOUSE_ENCODINGS: &[u16] = &[1006, 1016];
/// The other private modes xterm.js knows: cursor keys, reverse wrap, focus
/// reports and bracketed paste.
const OTHER_MODES: &[u16] = &[
    1,
    ORIGIN,
    LINE_WRAP,
    SHOW_CURSOR,
    45,
    APP_KEYPAD,
    1004,
    2004,
    SYNC_UPDATE,
];

#[derive(Clone, Copy)]
struct Size {
    cols: usize,
    rows: usize,
}

impl Size {
    /// xterm.js takes no terminal smaller than this.
    fn new(cols: u16, rows: u16) -> Self {
        Self {
            cols: usize::from(cols.max(2)),
            rows: usize::from(rows.max(1)),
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

/// The first and last row that scroll, from 0.
#[derive(Clone, Copy, PartialEq)]
struct Region {
    top: usize,
    bottom: usize,
}

/// Where the byte stream stands.
#[derive(Clone, Copy, PartialEq)]
enum Reading {
    Text,
    Escape,
    Csi,
    Osc,
    /// DCS, SOS, PM or APC: text the screen never shows.
    Ignored,
}

pub struct History {
    parser: Processor,
    screen: Screen,
    reading: Reading,
    /// The bytes of an unfinished character or escape sequence.
    unfinished: Vec<u8>,
}

impl History {
    pub fn new(cols: u16, rows: u16, lines: usize) -> Self {
        Self {
            parser: Processor::new(),
            screen: Screen::new(Size::new(cols, rows), lines),
            reading: Reading::Text,
            unfinished: Vec::new(),
        }
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.screen.resize(Size::new(cols, rows));
    }

    /// Changes how many lines scroll back.
    pub fn keep(&mut self, lines: usize) {
        self.screen.term.set_options(config(lines));
    }

    pub fn feed(&mut self, mut bytes: &[u8]) {
        while let Some(&byte) = bytes.first() {
            if self.reading == Reading::Text {
                let end = bytes
                    .iter()
                    .position(|&byte| byte == 0x1b)
                    .unwrap_or(bytes.len());
                let (text, rest) = bytes.split_at(end);
                self.text(text);
                bytes = rest;
                if !bytes.is_empty() {
                    self.unfinished.clear();
                    self.start_escape();
                    bytes = &bytes[1..];
                }
            } else {
                self.sequence_byte(byte);
                bytes = &bytes[1..];
            }
        }
    }

    /// Passes on whole characters, and keeps the start of one that the end of
    /// `bytes` cuts. Skips what is not UTF-8, as xterm.js does.
    fn text(&mut self, mut bytes: &[u8]) {
        while !self.unfinished.is_empty() && !bytes.is_empty() {
            let mut character = std::mem::take(&mut self.unfinished);
            if bytes[0] & 0xc0 != 0x80 {
                break;
            }
            character.push(bytes[0]);
            bytes = &bytes[1..];
            match std::str::from_utf8(&character) {
                Ok(_) => self.print(&character),
                Err(error) if error.error_len().is_none() => self.unfinished = character,
                Err(_) => {}
            }
        }
        while !bytes.is_empty() {
            let Err(error) = std::str::from_utf8(bytes) else {
                return self.print(bytes);
            };
            let (text, rest) = bytes.split_at(error.valid_up_to());
            self.print(text);
            match error.error_len() {
                Some(length) => bytes = &rest[length..],
                None => {
                    self.unfinished = rest.to_vec();
                    return;
                }
            }
        }
    }

    fn print(&mut self, text: &[u8]) {
        if let Some(last) = text.last() {
            self.parser.advance(&mut self.screen, text);
            self.screen.printed = *last >= b' ' && *last != 0x7f;
        }
    }

    fn start_escape(&mut self) {
        self.unfinished.push(0x1b);
        self.reading = Reading::Escape;
    }

    fn sequence_byte(&mut self, byte: u8) {
        let in_string = matches!(self.reading, Reading::Osc | Reading::Ignored);
        match byte {
            // Cancel.
            0x18 | 0x1a => self.finish(false),
            0x1b => {
                self.finish(self.reading == Reading::Osc);
                self.start_escape();
            }
            0x07 if self.reading == Reading::Osc => self.finish(true),
            0x00..=0x1f if !in_string => {
                // A control inside a sequence acts at once.
                self.parser.advance(&mut self.screen, &[byte]);
                self.screen.printed = false;
            }
            0x80.. if !in_string => self.finish(false),
            0x7f if !in_string => {}
            _ => {
                if self.unfinished.len() < MAX_SEQUENCE {
                    self.unfinished.push(byte);
                }
                match self.reading {
                    Reading::Escape if self.unfinished.len() == 2 => match byte {
                        b'[' => self.reading = Reading::Csi,
                        b']' => self.reading = Reading::Osc,
                        b'P' | b'X' | b'^' | b'_' => self.reading = Reading::Ignored,
                        b' '..=b'/' => {}
                        _ => self.finish(true),
                    },
                    Reading::Escape if byte >= b'0' => self.finish(true),
                    Reading::Csi if byte >= b'@' => self.finish(true),
                    _ => {}
                }
            }
        }
    }

    /// Ends the sequence and, when `apply`, hands it over whole. The parser so
    /// never waits inside one.
    fn finish(&mut self, apply: bool) {
        let mut sequence = std::mem::take(&mut self.unfinished);
        let was_osc = self.reading == Reading::Osc;
        self.reading = Reading::Text;
        let after_character = std::mem::take(&mut self.screen.printed);
        if !apply || sequence.len() >= MAX_SEQUENCE {
            return;
        }
        if sequence.ends_with(b"b") && sequence.starts_with(b"\x1b[") && !after_character {
            // Only a character just printed can be repeated.
            return;
        }
        if was_osc {
            sequence.push(0x07);
        }
        if sequence == b"\x1b[!p" {
            return self.screen.soft_reset();
        }
        self.parser.advance(&mut self.screen, &sequence);
        // The parser would hold back a synchronized update until it ends, and
        // a snapshot meanwhile would be out of date.
        if self.parser.sync_timeout().pending_timeout() {
            self.parser.stop_sync(&mut self.screen);
            self.screen.modes.insert(SYNC_UPDATE);
        }
    }

    /// Escape sequences that rebuild this terminal in an empty xterm.js of the
    /// same size, then the bytes of whatever is unfinished.
    pub fn snapshot(&mut self) -> Vec<u8> {
        let mut writer = Writer::default();
        self.screen.write(&mut writer);
        writer.out.extend_from_slice(&self.unfinished);
        writer.out
    }

    /// Every row, history first.
    #[cfg(test)]
    pub fn rows(&self) -> Vec<String> {
        let grid = self.screen.term.grid();
        (grid.topmost_line().0..=grid.bottommost_line().0)
            .map(|line| {
                let row: String = (&grid[Line(line)]).into_iter().map(|cell| cell.c).collect();
                row.trim_end().to_string()
            })
            .collect()
    }
}

fn config(lines: usize) -> Config {
    Config {
        scrolling_history: lines.min(MAX_LINES),
        osc52: Osc52::Disabled,
        ..Config::default()
    }
}

/// The terminal's cells, and the state `Term` keeps private or xterm.js keeps
/// differently.
struct Screen {
    term: Term<VoidListener>,
    /// Of the screen in use. xterm.js has one for each.
    region: Region,
    /// Of the main screen while the second one is in use.
    main_region: Region,
    /// The private modes that are on.
    modes: BTreeSet<u16>,
    cursor_style: Option<CursorStyle>,
    cursor_blink: Option<bool>,
    /// The second character set is in use.
    shifted: bool,
    /// The last thing read was a character, which a combining mark can join.
    printed: bool,
}

impl Screen {
    fn new(size: Size, lines: usize) -> Self {
        let region = Region {
            top: 0,
            bottom: size.rows - 1,
        };
        Self {
            term: Term::new(config(lines), &size, VoidListener),
            region,
            main_region: region,
            modes: BTreeSet::from([LINE_WRAP, SHOW_CURSOR]),
            cursor_style: None,
            cursor_blink: None,
            shifted: false,
            printed: false,
        }
    }

    fn full_region(&self) -> Region {
        Region {
            top: 0,
            bottom: self.term.screen_lines() - 1,
        }
    }

    fn resize(&mut self, size: Size) {
        if size.cols == self.term.columns() && size.rows == self.term.screen_lines() {
            return;
        }
        self.term.resize(size);
        self.region = self.full_region();
        self.main_region = self.region;
        self.printed = false;
    }

    fn on_second_screen(&self) -> bool {
        self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    fn cursor(&mut self) -> &mut Cursor<Cell> {
        &mut self.term.grid_mut().cursor
    }

    /// `Term` blanks the cell before the second half of a wide character when it
    /// writes there, even if an erase left that half alone.
    fn mend(&mut self) {
        let last = self.term.last_column().0;
        let grid = self.term.grid_mut();
        let point = grid.cursor.point;
        let row = &mut grid[point.line];
        for column in point.column.0.max(1)..=(point.column.0 + 1).min(last) {
            if row[Column(column)].flags.contains(Flags::WIDE_CHAR_SPACER)
                && !row[Column(column - 1)].flags.contains(Flags::WIDE_CHAR)
            {
                row[Column(column)].flags.remove(Flags::WIDE_CHAR_SPACER);
            }
        }
    }

    fn in_region(&mut self) -> bool {
        let line = self.cursor().point.line.0 as usize;
        (self.region.top..=self.region.bottom).contains(&line)
    }

    /// Sets the scroll region without moving the cursor.
    fn use_region(&mut self, region: Region) {
        self.region = region;
        let cursor = self.cursor().clone();
        self.term
            .set_scrolling_region(region.top + 1, Some(region.bottom + 1));
        *self.cursor() = cursor;
    }

    fn enter_second_screen(&mut self) {
        self.term.save_cursor_position();
        if !self.on_second_screen() {
            self.main_region = self.region;
            self.term.swap_alt();
            self.use_region(self.full_region());
        }
    }

    fn leave_second_screen(&mut self) {
        if self.on_second_screen() {
            self.term.swap_alt();
            self.use_region(self.main_region);
        }
    }

    /// Scrolls rows from the top of the screen up, keeping none in the history.
    fn drop_top_rows(&mut self, count: usize) {
        let grid = self.term.grid_mut();
        let end = self.region.bottom + 1;
        let kept = end.saturating_sub(count);
        for line in 0..kept {
            let row = grid[Line((line + count) as i32)].clone();
            grid[Line(line as i32)] = row;
        }
        grid.reset_region(Line(kept as i32)..Line(end as i32));
    }

    /// DECSTR, which the parser does not pass on.
    fn soft_reset(&mut self) {
        self.modes
            .retain(|mode| MOUSE_PROTOCOLS.contains(mode) || MOUSE_ENCODINGS.contains(mode));
        self.modes.extend([LINE_WRAP, SHOW_CURSOR]);
        self.cursor_style = None;
        self.shifted = false;
        self.term
            .unset_private_mode(NamedPrivateMode::Origin.into());
        self.term
            .set_private_mode(NamedPrivateMode::LineWrap.into());
        self.term.unset_mode(NamedMode::Insert.into());
        self.term.set_active_charset(CharsetIndex::G0);
        self.use_region(self.full_region());
        let grid = self.term.grid_mut();
        grid.cursor.template = Cell::default();
        grid.cursor.charsets = Default::default();
        grid.saved_cursor = Cursor::default();
    }

    fn switch_mode(&mut self, mode: u16, on: bool) {
        for group in [MOUSE_PROTOCOLS, MOUSE_ENCODINGS] {
            if group.contains(&mode) {
                self.modes.retain(|other| !group.contains(other));
            }
        }
        if !on {
            self.modes.remove(&mode);
        } else if [MOUSE_PROTOCOLS, MOUSE_ENCODINGS, OTHER_MODES]
            .iter()
            .any(|group| group.contains(&mode))
        {
            self.modes.insert(mode);
        }
    }

    /// The columns a tab stops at, found by tabbing along a row.
    fn tab_stops(&mut self) -> Vec<usize> {
        let cursor = self.cursor().clone();
        let last = self.term.last_column();
        self.cursor().point.column = Column(0);
        let mut stops = Vec::new();
        loop {
            self.term.move_forward_tabs(1);
            let column = self.cursor().point.column;
            if column == last {
                break;
            }
            stops.push(column.0);
        }
        *self.cursor() = cursor;
        stops
    }

    fn write(&mut self, writer: &mut Writer) {
        if self.on_second_screen() {
            // Swapping clears the second screen.
            let second = self.term.grid().clone();
            self.term.swap_alt();
            self.write_main(writer, self.main_region);
            self.term.swap_alt();
            *self.term.grid_mut() = second;
            // This saves the main screen's cursor and fills the second screen
            // with the pen's background.
            writer.push("\x1b[?1049h");
            writer.set_pen(&Cell::default());
            writer.push("\x1b[2J\x1b[H");
            writer.rows(self.term.grid());
            writer.region(self.region, self.full_region());
            writer.saved_cursor(&self.term.grid().saved_cursor);
        } else {
            self.write_main(writer, self.region);
        }

        for index in 0..256 {
            if let Some(color) = self.term.colors()[index] {
                writer.push(format_args!("\x1b]4;{index};{}\x07", rgb(color)));
            }
        }
        for (code, name) in [
            (10, NamedColor::Foreground),
            (11, NamedColor::Background),
            (12, NamedColor::Cursor),
        ] {
            if let Some(color) = self.term.colors()[name] {
                writer.push(format_args!("\x1b]{code};{}\x07", rgb(color)));
            }
        }
        if let Some(on) = self.cursor_blink {
            writer.push(if on { "\x1b[?12h" } else { "\x1b[?12l" });
        }
        if let Some(style) = self.cursor_style {
            let shape = match style.shape {
                CursorShape::Underline => 3,
                CursorShape::Beam => 5,
                _ => 1,
            };
            writer.push(format_args!("\x1b[{} q", shape + u8::from(!style.blinking)));
        }
        for mode in [LINE_WRAP, SHOW_CURSOR] {
            if !self.modes.contains(&mode) {
                writer.push(format_args!("\x1b[?{mode}l"));
            }
        }
        for mode in &self.modes {
            if ![LINE_WRAP, SHOW_CURSOR].contains(mode) {
                writer.push(format_args!("\x1b[?{mode}h"));
            }
        }
        if self.term.mode().contains(TermMode::LINE_FEED_NEW_LINE) {
            writer.push("\x1b[20h");
        }

        let top = if self.modes.contains(&ORIGIN) {
            self.region.top
        } else {
            0
        };
        // A combining mark or a repeat may follow and needs the character
        // before it, so that character comes last.
        if self.printed {
            self.write_charsets(writer);
            writer.cursor(self.term.grid(), top, true);
        } else {
            writer.cursor(self.term.grid(), top, false);
            self.write_charsets(writer);
        }
        if self.term.mode().contains(TermMode::INSERT) {
            writer.push("\x1b[4h");
        }
    }

    /// Writes the main screen, which must be the one in use.
    fn write_main(&mut self, writer: &mut Writer, region: Region) {
        writer.rows(self.term.grid());
        let stops = self.tab_stops();
        let columns = self.term.columns();
        if !stops.iter().copied().eq((8..columns - 1).step_by(8)) {
            writer.push("\x1b[3g");
            for column in stops {
                writer.push(format_args!("\x1b[{}G\x1bH", column + 1));
            }
        }
        writer.region(region, self.full_region());
        writer.saved_cursor(&self.term.grid().saved_cursor);
    }

    fn write_charsets(&self, writer: &mut Writer) {
        let charsets = &self.term.grid().cursor.charsets;
        for (index, name) in [(CharsetIndex::G0, '('), (CharsetIndex::G1, ')')] {
            if charsets[index] == StandardCharset::SpecialCharacterAndLineDrawing {
                writer.push(format_args!("\x1b{name}0"));
            }
        }
        if self.shifted {
            writer.push("\x0e");
        }
    }
}

fn rgb(color: Rgb) -> String {
    format!("rgb:{:02x}/{:02x}/{:02x}", color.r, color.g, color.b)
}

/// Passes these on to `Term` as they are.
macro_rules! pass_on {
    ($($name:ident($($argument:ident: $kind:ty),*);)*) => {
        $(fn $name(&mut self, $($argument: $kind),*) {
            self.term.$name($($argument),*);
        })*
    };
}

/// What is absent here does nothing. That covers every query: this terminal
/// must never answer the program.
impl Handler for Screen {
    pass_on! {
        goto(line: i32, column: usize);
        goto_line(line: i32);
        goto_col(column: usize);
        move_forward(columns: usize);
        move_backward(columns: usize);
        move_forward_tabs(count: u16);
        backspace();
        carriage_return();
        reverse_index();
        set_horizontal_tabstop();
        clear_tabs(mode: TabulationClearMode);
        clear_line(mode: LineClearMode);
        save_cursor_position();
        set_mode(mode: Mode);
        unset_mode(mode: Mode);
        configure_charset(index: CharsetIndex, charset: StandardCharset);
        set_color(index: usize, color: Rgb);
        reset_color(index: usize);
        set_hyperlink(link: Option<VteHyperlink>);
    }

    fn input(&mut self, c: char) {
        let code = c as u32;
        let narrow = code >= NARROW[0].0
            && NARROW
                .binary_search_by(|&(first, last)| {
                    if last < code {
                        std::cmp::Ordering::Less
                    } else if first > code {
                        std::cmp::Ordering::Greater
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .is_ok();
        self.mend();
        if !narrow {
            return self.term.input(c);
        }
        self.term.input('\u{2500}');
        let cursor = self.cursor();
        let mut point = cursor.point;
        if !cursor.input_needs_wrap {
            point.column -= 1;
        }
        self.term.grid_mut()[point].c = c;
    }

    fn move_up(&mut self, lines: usize) {
        let above = self.cursor().point.line.0 as usize;
        let room = above.checked_sub(self.region.top).unwrap_or(above);
        self.term.move_up(lines.min(room));
    }

    fn move_down(&mut self, lines: usize) {
        let line = self.cursor().point.line.0 as usize;
        let room = (self.region.bottom.checked_sub(line))
            .unwrap_or_else(|| self.term.screen_lines() - 1 - line);
        self.term.move_down(lines.min(room));
    }

    fn move_down_and_cr(&mut self, lines: usize) {
        self.move_down(lines);
        self.term.carriage_return();
    }

    fn move_up_and_cr(&mut self, lines: usize) {
        self.move_up(lines);
        self.term.carriage_return();
    }

    /// `Term` would write the tab into the cell, and wrap at the last column.
    fn put_tab(&mut self, count: u16) {
        self.term.move_forward_tabs(count);
    }

    fn move_backward_tabs(&mut self, count: u16) {
        if !self.cursor().input_needs_wrap {
            self.term.move_backward_tabs(count);
        }
    }

    fn linefeed(&mut self) {
        self.term.linefeed();
        self.cursor().input_needs_wrap = false;
    }

    fn insert_blank(&mut self, count: usize) {
        self.term.insert_blank(count);
        self.cursor().input_needs_wrap = false;
    }

    fn delete_chars(&mut self, count: usize) {
        self.term.delete_chars(count);
        self.cursor().input_needs_wrap = false;
    }

    fn erase_chars(&mut self, count: usize) {
        self.term.erase_chars(count);
        self.cursor().input_needs_wrap = false;
    }

    fn insert_blank_lines(&mut self, count: usize) {
        if self.in_region() {
            self.term.insert_blank_lines(count);
            self.term.carriage_return();
        }
    }

    fn delete_lines(&mut self, count: usize) {
        if self.in_region() {
            if self.cursor().point.line == 0 {
                self.drop_top_rows(count);
            } else {
                self.term.delete_lines(count);
            }
            self.term.carriage_return();
        }
    }

    fn scroll_up(&mut self, count: usize) {
        if self.region.top == 0 {
            self.drop_top_rows(count);
        } else {
            self.term.scroll_up(count);
        }
    }

    fn scroll_down(&mut self, count: usize) {
        // The new rows are blank whatever the pen's background.
        let pen = std::mem::take(&mut self.cursor().template);
        self.term.scroll_down(count);
        self.cursor().template = pen;
    }

    fn clear_screen(&mut self, mode: ClearMode) {
        match mode {
            // `Term` would scroll the screen into the history first.
            ClearMode::All => self.term.grid_mut().reset_region(..),
            ClearMode::Above => {
                self.term.clear_screen(ClearMode::Above);
                // `Term` skips the first row when the cursor is on the second.
                if self.cursor().point.line == 1 {
                    self.term.grid_mut().reset_region(..Line(1));
                }
            }
            ClearMode::Below if self.cursor().input_needs_wrap => {
                let last = self.term.grid_mut().cursor_cell().clone();
                self.term.clear_screen(ClearMode::Below);
                *self.term.grid_mut().cursor_cell() = last;
            }
            ClearMode::Below | ClearMode::Saved => self.term.clear_screen(mode),
        }
    }

    /// A cursor saved past the last column comes back in it.
    fn restore_cursor_position(&mut self) {
        self.term.restore_cursor_position();
        self.cursor().input_needs_wrap = false;
    }

    fn reset_state(&mut self) {
        self.term.reset_state();
        self.region = self.full_region();
        self.main_region = self.region;
        self.modes = BTreeSet::from([LINE_WRAP, SHOW_CURSOR]);
        self.cursor_style = None;
        self.shifted = false;
    }

    fn terminal_attribute(&mut self, attribute: Attr) {
        self.term.terminal_attribute(match attribute {
            // SGR 21.
            Attr::CancelBold => Attr::DoubleUnderline,
            attribute => attribute,
        });
    }

    fn set_cursor_style(&mut self, style: Option<CursorStyle>) {
        self.cursor_style = style;
    }

    fn set_private_mode(&mut self, mode: PrivateMode) {
        let code = mode.raw();
        self.switch_mode(code, true);
        match code {
            12 => self.cursor_blink = Some(true),
            47 | 1047 | 1049 => self.enter_second_screen(),
            1048 => self.term.save_cursor_position(),
            LINE_WRAP | ORIGIN => self.term.set_private_mode(mode),
            _ => {}
        }
    }

    fn unset_private_mode(&mut self, mode: PrivateMode) {
        let code = mode.raw();
        self.switch_mode(code, false);
        match code {
            12 => self.cursor_blink = Some(false),
            47 | 1047 => self.leave_second_screen(),
            1049 => {
                self.leave_second_screen();
                self.restore_cursor_position();
            }
            1048 => self.restore_cursor_position(),
            LINE_WRAP => self.term.unset_private_mode(mode),
            ORIGIN => {
                self.term.unset_private_mode(mode);
                self.term.goto(0, 0);
            }
            _ => {}
        }
    }

    fn set_scrolling_region(&mut self, top: usize, bottom: Option<usize>) {
        let rows = self.term.screen_lines();
        let bottom = bottom.unwrap_or(rows).min(rows);
        if bottom > top {
            self.region = Region {
                top: top - 1,
                bottom: bottom - 1,
            };
            self.term.set_scrolling_region(top, Some(bottom));
        }
    }

    fn set_keypad_application_mode(&mut self) {
        self.modes.insert(APP_KEYPAD);
    }

    fn unset_keypad_application_mode(&mut self) {
        self.modes.remove(&APP_KEYPAD);
    }

    fn set_active_charset(&mut self, index: CharsetIndex) {
        self.shifted = index == CharsetIndex::G1;
        self.term.set_active_charset(index);
    }

    fn decaln(&mut self) {
        self.term.decaln();
        self.term.goto(0, 0);
    }
}

const STYLES: [(Flags, &str); 11] = [
    (Flags::BOLD, ";1"),
    (Flags::DIM, ";2"),
    (Flags::ITALIC, ";3"),
    (Flags::UNDERLINE, ";4"),
    (Flags::DOUBLE_UNDERLINE, ";4:2"),
    (Flags::UNDERCURL, ";4:3"),
    (Flags::DOTTED_UNDERLINE, ";4:4"),
    (Flags::DASHED_UNDERLINE, ";4:5"),
    (Flags::INVERSE, ";7"),
    (Flags::HIDDEN, ";8"),
    (Flags::STRIKEOUT, ";9"),
];
/// The flags that say where a cell stands in its row, not how it looks.
const LAYOUT: Flags = Flags::WRAPLINE
    .union(Flags::WIDE_CHAR)
    .union(Flags::WIDE_CHAR_SPACER)
    .union(Flags::LEADING_WIDE_CHAR_SPACER);

/// True when only the background of `cell` can be seen.
fn is_blank(cell: &Cell) -> bool {
    cell.c == ' ' && cell.flags.is_empty() && cell.extra.is_none()
}

/// How the next character will look.
#[derive(Clone, PartialEq)]
struct Pen {
    fg: Color,
    bg: Color,
    flags: Flags,
    underline: Option<Color>,
}

impl From<&Cell> for Pen {
    fn from(cell: &Cell) -> Self {
        Self {
            fg: cell.fg,
            bg: cell.bg,
            flags: cell.flags.difference(LAYOUT),
            underline: cell.underline_color(),
        }
    }
}

struct Writer {
    out: Vec<u8>,
    pen: Pen,
    link: Option<Hyperlink>,
}

impl Default for Writer {
    fn default() -> Self {
        Self {
            out: Vec::new(),
            pen: Pen::from(&Cell::default()),
            link: None,
        }
    }
}

impl Writer {
    fn push(&mut self, text: impl std::fmt::Display) {
        write!(self.out, "{text}").expect("a Vec takes every write");
    }

    fn set_pen(&mut self, like: &Cell) {
        let pen = Pen::from(like);
        if pen != self.pen {
            self.out.extend_from_slice(b"\x1b[0");
            for (flag, code) in STYLES {
                if pen.flags.contains(flag) {
                    self.out.extend_from_slice(code.as_bytes());
                }
            }
            self.color(pen.fg, 30);
            self.color(pen.bg, 40);
            if let Some(color) = pen.underline {
                self.color(color, 50);
            }
            self.out.push(b'm');
            self.pen = pen;
        }
        let link = like.hyperlink();
        if link != self.link {
            match &link {
                Some(link) => {
                    self.push(format_args!("\x1b]8;id={};{}\x07", link.id(), link.uri()));
                }
                None => self.push("\x1b]8;;\x07"),
            }
            self.link = link;
        }
    }

    /// `base` is 30 for the text, 40 for its background and 50 for its
    /// underline, which has no named colors.
    fn color(&mut self, color: Color, base: usize) {
        match color {
            Color::Named(name) => match name as usize {
                index @ 0..=7 => self.push(format_args!(";{}", base + index)),
                index @ 8..=15 => self.push(format_args!(";{}", base + 60 + index - 8)),
                _ => {}
            },
            Color::Indexed(index) => self.push(format_args!(";{};5;{index}", base + 8)),
            Color::Spec(Rgb { r, g, b }) => {
                self.push(format_args!(";{};2;{r};{g};{b}", base + 8));
            }
        }
    }

    fn character(&mut self, cell: &Cell, c: char) {
        self.set_pen(cell);
        let mut buffer = [0; 4];
        self.out
            .extend_from_slice(c.encode_utf8(&mut buffer).as_bytes());
        for mark in cell.zerowidth().into_iter().flatten() {
            self.out
                .extend_from_slice(mark.encode_utf8(&mut buffer).as_bytes());
        }
    }

    /// Writes every row of an empty terminal, history first. The cursor ends
    /// somewhere on the last row.
    fn rows(&mut self, grid: &Grid<Cell>) {
        let columns = grid.columns();
        let (first, last) = (grid.topmost_line().0, grid.bottommost_line().0);
        let mut wrapped = false;
        for line in first..=last {
            if line != first && !wrapped {
                // A row scrolls in with the pen's background.
                self.set_pen(&Cell::default());
                self.out.extend_from_slice(b"\r\n");
            }
            let row = &grid[Line(line)][..];
            let end_cell = &row[columns - 1];
            let wraps = line != last && end_cell.flags.contains(Flags::WRAPLINE);
            let mut end = columns;
            if !wraps && is_blank(end_cell) {
                end = row
                    .iter()
                    .rposition(|cell| !is_blank(cell) || cell.bg != end_cell.bg)
                    .map_or(0, |column| column + 1);
            }
            if wrapped {
                // The row above only wraps once something follows it.
                end = end.max(1);
            }
            let mut column = 0;
            while column < end {
                let cell = &row[column];
                let is_wide = cell.flags.contains(Flags::WIDE_CHAR)
                    && row
                        .get(column + 1)
                        .is_some_and(|next| next.flags.contains(Flags::WIDE_CHAR_SPACER));
                if is_wide {
                    self.character(cell, cell.c);
                    column += 2;
                    continue;
                }
                // Half of a wide character, or the room one did not fit in.
                let c = if cell.flags.intersects(LAYOUT.difference(Flags::WRAPLINE)) {
                    ' '
                } else {
                    cell.c
                };
                self.character(cell, c);
                column += 1;
            }
            let background = Cell::from(end_cell.bg);
            if end < columns && (wrapped || background != Cell::default()) {
                self.set_pen(&background);
                self.out.extend_from_slice(b"\x1b[K");
            }
            wrapped = wraps;
        }
        self.set_pen(&Cell::default());
    }

    fn region(&mut self, region: Region, full: Region) {
        if region != full {
            self.push(format_args!(
                "\x1b[{};{}r",
                region.top + 1,
                region.bottom + 1
            ));
        }
    }

    fn go_to(&mut self, line: usize, column: usize) {
        self.push(format_args!("\x1b[{};{}H", line + 1, column + 1));
    }

    fn saved_cursor(&mut self, cursor: &Cursor<Cell>) {
        self.go_to(cursor.point.line.0 as usize, cursor.point.column.0);
        self.set_pen(&cursor.template);
        self.out.extend_from_slice(b"\x1b7");
    }

    /// Places the cursor, with rows counted from `top`. One that waits past
    /// the last column gets there by printing the last cell again; `reprint`
    /// does so at any column.
    fn cursor(&mut self, grid: &Grid<Cell>, top: usize, reprint: bool) {
        let cursor = &grid.cursor;
        let row = &grid[cursor.point.line][..];
        let line = (cursor.point.line.0 as usize).saturating_sub(top);
        let mut column = cursor.point.column.0;
        if cursor.input_needs_wrap || (reprint && column > 0) {
            if !cursor.input_needs_wrap {
                column -= 1;
            }
            if column > 0 && row[column].flags.contains(Flags::WIDE_CHAR_SPACER) {
                column -= 1;
            }
            self.go_to(line, column);
            self.character(&row[column], row[column].c);
        } else {
            self.go_to(line, column);
        }
        self.set_pen(&cursor.template);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLS: u16 = 24;
    const ROWS: u16 = 6;
    const LINES: usize = 50;

    /// Every kind of output a snapshot has to rebuild, one after another.
    fn stream() -> Vec<u8> {
        [
            "\x1b]0;titlé\x1b\\plain \x1b[1;31mred\x1b[0m \x1b[38;5;120;48;2;1;2;3mrgb\x1b[m\r\n",
            // Two-column characters, one-column ones and combining marks.
            "端末 wide ☰ e\u{301}x 👍🏽 é\r\n",
            "\x1b]8;id=a;https://x.test/a;b\x07link \x1b[4:3mcurl\x1b[24m\x1b]8;;\x07\r\n",
            // Wrapped lines: with a background, with a wide character that does
            // not fit, and with a cursor that waits past the last column.
            "\x1b[44mthis line is long enough to wrap round 端末\x1b[m\r\n",
            &format!("{}端b\r\n", "a".repeat(23)),
            &format!("{}\x1b[32m{}\x1b[m\r\n", "b".repeat(24), "c".repeat(24)),
            // A scroll region, and lines inserted and deleted in it.
            "\x1b[2;4r\x1b[4;1Hr1\r\nr2\r\nr3\x1b[3;5H\x1b7\x1b[L\x1b[2M\x1b8\x1b[r\x1b[6;1H",
            "\x1b[?2026h\x1b[1;1H\x1b[45mredraw\x1b[K\x1b[m\x1b[3;1Hmid\x1b[?2026l\x1b[6;1H\n",
            &format!(
                "\x1b(0lqk\x1b(B \x1b[5b\x1b[41m{}\r\n\x1b[m",
                "z".repeat(30)
            ),
            "\x1b[?1h\x1b=\x1b[?2004h\x1b[?1002h\x1b[?1006h\x1b[5 q",
            // The second screen, with its own scroll region.
            "\x1b[33m\x1b[?1049h\x1b[2J\x1b[H\x1b[2;5r\x1b[1;1Hstatus 端\x1b[5;1H~\r\n~\r\n~",
            &format!("\x1b[7m\x1b[6;1H{}\x1b[m", "-".repeat(24)),
            "\x1b[3;9H\x1b[?25lxy\x1b[?25h\x1b[r\x1b[?1049l\x1b[?1l\x1b>done\r\n",
            "\x1b]8;id=b;http://y.test\x07open\x1b[4mlast\x1b[24m",
        ]
        .concat()
        .into_bytes()
    }

    fn history(bytes: &[u8]) -> History {
        let mut history = History::new(COLS, ROWS, LINES);
        history.feed(bytes);
        history
    }

    #[test]
    fn a_view_that_attaches_at_any_byte_ends_like_one_that_saw_them_all() {
        let stream = stream();
        let mut whole = history(&stream);
        let end = whole.snapshot();
        for cut in 0..=stream.len() {
            let (seen, rest) = stream.split_at(cut);
            let mut original = history(seen);
            let snapshot = original.snapshot();
            assert_eq!(original.snapshot(), snapshot, "byte {cut}: it changed");

            let mut restored = history(&snapshot);
            assert_eq!(restored.rows(), original.rows(), "byte {cut}");
            assert_eq!(
                restored.screen.term.grid().cursor,
                original.screen.term.grid().cursor,
                "byte {cut}"
            );
            assert_eq!(restored.screen.modes, original.screen.modes, "byte {cut}");
            restored.feed(rest);
            assert!(restored.snapshot() == end, "byte {cut}: the rest differs");
        }
        let text = whole.rows();
        assert_eq!(text.first().unwrap(), "plain red rgb");
        assert_eq!(text.last().unwrap(), "openlast");
    }

    /// `terminalSnapshot.test.ts` loads these into the real xterm.js. Set
    /// `GLASSWORK_UPDATE_TERMINAL_SNAPSHOTS` to write them again.
    #[test]
    fn the_snapshots_the_view_is_tested_with_are_current() {
        let latin1 = |bytes: &[u8]| -> String { bytes.iter().map(|&b| char::from(b)).collect() };
        let stream = stream();
        let snapshots: Vec<_> = (0..=stream.len())
            .step_by(11)
            .map(|cut| {
                serde_json::json!({
                    "at": cut,
                    "bytes": latin1(&history(&stream[..cut]).snapshot()),
                })
            })
            .collect();
        let current = serde_json::json!({
            "cols": COLS,
            "rows": ROWS,
            "scrollback": LINES,
            "stream": latin1(&stream),
            "snapshots": snapshots,
        });
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/fixtures/terminal/snapshots.json"
        );
        if std::env::var_os("GLASSWORK_UPDATE_TERMINAL_SNAPSHOTS").is_some() {
            let text = serde_json::to_string_pretty(&current).unwrap() + "\n";
            std::fs::write(path, text).unwrap();
        }
        let saved = std::fs::read_to_string(path).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
        assert!(saved == current, "{path} is out of date");
    }

    #[test]
    fn a_synchronized_update_shows_before_it_ends() {
        let mut history = history(b"\x1b[?2026h\x1b[2J\x1b[Hhalf");
        assert_eq!(history.rows()[0], "half");
        assert!(String::from_utf8(history.snapshot())
            .unwrap()
            .contains("\x1b[?2026h"));
    }

    #[test]
    fn history_stops_at_the_limit() {
        let mut history = History::new(COLS, ROWS, usize::MAX);
        for line in 0..MAX_LINES + 100 {
            history.feed(format!("\r\n{line}").as_bytes());
        }
        let kept = |history: &History| history.rows().len() - usize::from(ROWS);
        assert_eq!(kept(&history), MAX_LINES);
        history.keep(10);
        assert_eq!(kept(&history), 10);
        assert_eq!(history.rows().last().unwrap(), "10099");
    }

    /// The release build aborts on a panic, so no output may cause one.
    #[test]
    fn no_output_or_size_panics() {
        const PIECES: &[&str] = &[
            "\x1b[",
            "\x1b]8;;x\x07",
            "\x1b",
            "[",
            ";",
            "?",
            "1049",
            "h",
            "l",
            "r",
            "端",
            "👍🏽",
            "\u{301}",
            "\r",
            "\n",
            "\t",
            "\x08",
            "9999",
            "0",
            "1",
            "2",
            "J",
            "K",
            "L",
            "M",
            "P",
            "@",
            "X",
            "S",
            "T",
            "b",
            "m",
            "H",
            "A",
            "B",
            "C",
            "D",
            "I",
            "Z",
            "\x1b7",
            "\x1b8",
            "\x1bM",
            "\x1bc",
            "\x1b[!p",
            "\x1b#8",
            "\x1b[?6h",
            "\x1b[4h",
            "\x1b[3g",
            "\x1bH",
            "wide text ",
            "\x1b(0",
            "\x0e",
        ];
        let mut state = 7_u32;
        let mut random = |below: usize| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as usize % below
        };
        for _ in 0..400 {
            let mut history = History::new(random(12) as u16, random(5) as u16, random(8));
            for _ in 0..100 {
                match random(20) {
                    0 => history.resize(random(12) as u16, random(5) as u16),
                    1 => history.keep(random(8)),
                    2 => history.feed(&[random(256) as u8]),
                    _ => history.feed(PIECES[random(PIECES.len())].as_bytes()),
                }
                history.snapshot();
            }
        }
    }

    #[test]
    #[cfg_attr(debug_assertions, ignore = "measures the release build")]
    fn ten_thousand_lines_take_under_50_ms() {
        let mut history = History::new(120, 40, MAX_LINES);
        for line in 0..MAX_LINES + 40 {
            let color = line % 256;
            let words = "some words ".repeat(9);
            history.feed(format!("\x1b[38;5;{color}m{line:6} \x1b[1m{words}\x1b[m\r\n").as_bytes());
        }
        let started = std::time::Instant::now();
        let snapshot = history.snapshot();
        let took = started.elapsed();
        println!("{} bytes in {took:?}", snapshot.len());
        assert!(took < std::time::Duration::from_millis(50), "took {took:?}");
    }
}
