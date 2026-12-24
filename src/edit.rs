//! The line editor behind `input()`.
//!
//! The visitor's terminal never says where its cursor is. The host keeps the
//! same screen the visitor sees and reads the cursor from there: a line can
//! then wrap at the edge and scroll the screen and still be edited anywhere.

use crate::term::{COLS, ROWS, emulator};
use std::cell::RefCell;
use std::rc::Rc;
use unicode_width::UnicodeWidthChar;

/// The screen of the visitor, fed with everything the room writes.
#[derive(Clone)]
pub struct Mirror(Rc<RefCell<vt100::Parser>>);

impl Mirror {
    pub fn new() -> Mirror {
        Mirror(Rc::new(RefCell::new(emulator())))
    }

    pub fn write(&self, bytes: &[u8]) {
        self.0.borrow_mut().process(bytes);
    }

    /// Row and column of the cursor. The column is `COLS` when the last
    /// character filled the row and the next one will wrap.
    fn cursor(&self) -> (i32, i32) {
        let (row, col) = self.0.borrow().screen().cursor_position();
        (row as i32, col as i32)
    }
}

/// Moves the cursor off the edge of a full row, to the start of the next.
const WRAP: &str = " \x08";

/// A line being typed. `emit` writes to the visitor and to the mirror.
pub struct Editor<'a, E> {
    emit: &'a dyn Fn(&str) -> Result<(), E>,
    mirror: &'a Mirror,
    /// Where the line starts. The row is negative once it scrolled away.
    start: (i32, i32),
    line: Vec<char>,
    /// The cursor, as a position in `line`.
    cur: usize,
    max: usize,
}

impl<'a, E> Editor<'a, E> {
    pub fn new(
        emit: &'a dyn Fn(&str) -> Result<(), E>,
        mirror: &'a Mirror,
        max: usize,
    ) -> Result<Editor<'a, E>, E> {
        if mirror.cursor().1 >= COLS as i32 {
            emit(WRAP)?;
        }
        Ok(Editor { emit, mirror, start: mirror.cursor(), line: Vec::new(), cur: 0, max })
    }

    /// One key. Keys that mean nothing here are ignored.
    pub fn key(&mut self, key: &str) -> Result<(), E> {
        let cells = self.cells();
        // What scrolled off the top cannot be reached.
        let first = cells.iter().position(|c| c.0 >= 0).unwrap_or(0);
        match key {
            "left" if self.cur > first => self.go(self.cur - 1),
            "right" if self.cur < self.line.len() => self.go(self.cur + 1),
            "home" => self.go(first),
            "end" => self.go(self.line.len()),
            "up" | "down" => {
                let (row, col) = cells[self.cur];
                let row = if key == "up" { row - 1 } else { row + 1 };
                match cells.iter().rposition(|c| c.0 == row && c.1 <= col) {
                    Some(i) if i >= first => self.go(i),
                    _ => Ok(()),
                }
            }
            "backspace" if self.cur > first => {
                self.cur -= 1;
                self.line.remove(self.cur);
                self.redraw(cells[cells.len() - 1])
            }
            "delete" if self.cur < self.line.len() => {
                self.line.remove(self.cur);
                self.redraw(cells[cells.len() - 1])
            }
            _ => {
                let mut chars = key.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) if !c.is_control() && self.line.len() < self.max => {
                        self.line.insert(self.cur, c);
                        self.cur += 1;
                        self.redraw(cells[cells.len() - 1])
                    }
                    _ => Ok(()),
                }
            }
        }
    }

    /// Enter: the cursor goes after the line, then on a new row.
    pub fn finish(mut self) -> Result<String, E> {
        self.go(self.line.len())?;
        (self.emit)("\n")?;
        Ok(self.line.into_iter().collect())
    }

    /// The place of each character on the screen, then of the end.
    fn cells(&self) -> Vec<(i32, i32)> {
        let (mut row, mut col) = self.start;
        let mut cells = Vec::with_capacity(self.line.len() + 1);
        for c in &self.line {
            let width = c.width().unwrap_or(0) as i32;
            if col + width > COLS as i32 {
                (row, col) = (row + 1, 0);
            }
            cells.push((row, col));
            col += width;
        }
        cells.push(if col >= COLS as i32 { (row + 1, 0) } else { (row, col) });
        cells
    }

    fn move_to(&self, (row, col): (i32, i32)) -> Result<(), E> {
        if self.mirror.cursor() == (row, col) {
            return Ok(());
        }
        (self.emit)(&format!("\x1b[{};{}H", row.clamp(0, ROWS as i32 - 1) + 1, col + 1))
    }

    fn go(&mut self, to: usize) -> Result<(), E> {
        self.cur = to;
        self.move_to(self.cells()[to])
    }

    /// Writes again what a change moved: from the character before the
    /// cursor to the end. `old_end` is where the line ended until now.
    fn redraw(&mut self, old_end: (i32, i32)) -> Result<(), E> {
        let cells = self.cells();
        let mut from = self.cur.saturating_sub(1);
        // An accent of its own goes with its letter. A wide character that
        // did not fit at the edge goes with the one it left there.
        let wide = |i: usize| self.line[i].width() == Some(2);
        while from > 0
            && from < self.line.len()
            && (self.line[from].width() == Some(0) || cells[from].1 == 0 && wide(from))
        {
            from -= 1;
        }
        while cells[from].0 < 0 {
            from += 1;
        }
        let at = if from == 0 { self.start } else { cells[from] };
        self.move_to(at)?;
        let mut text = String::new();
        let mut col = at.1;
        for (c, cell) in self.line[from..].iter().zip(&cells[from..]) {
            // The column a wide character leaves empty at the edge.
            if cell.1 == 0 && col == COLS as i32 - 1 {
                text.push(' ');
            }
            text.push(*c);
            col = cell.1 + c.width().unwrap_or(0) as i32;
        }
        if !text.is_empty() {
            (self.emit)(&text)?;
        }
        if self.mirror.cursor().1 >= COLS as i32 {
            (self.emit)(WRAP)?;
        }
        // The screen may have scrolled: the line starts higher now.
        let end = cells[cells.len() - 1];
        let scrolled = end.0 - self.mirror.cursor().0;
        self.start.0 -= scrolled;
        let gone = (old_end.0 - end.0) * COLS as i32 + old_end.1 - end.1;
        if gone > 0 {
            (self.emit)(&" ".repeat(gone as usize))?;
        }
        self.go(self.cur)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text on the screen and the cursor after these keys, for a line
    /// that starts after `before`.
    fn typed(before: &str, keys: &[String]) -> (String, i32, String) {
        let mirror = Mirror::new();
        mirror.write(before.as_bytes());
        let emit = |s: &str| {
            mirror.write(s.as_bytes());
            Ok::<(), ()>(())
        };
        let mut editor = Editor::new(&emit, &mirror, 300).unwrap();
        for k in keys {
            editor.key(k).unwrap();
        }
        editor.key("end").unwrap();
        let line = editor.line.iter().collect();
        let parser = mirror.0.borrow();
        let screen = parser.screen().rows(0, COLS).map(|r| r.trim_end().to_string() + "\n");
        let text: String = screen.collect();
        (text.trim_matches('\n').to_string(), mirror.cursor().1, line)
    }

    /// Whatever the way to a line, the screen shows it as if it had been
    /// typed in one go.
    #[test]
    fn edits_leave_the_screen_of_a_clean_line() {
        const KEYS: [&str; 16] = [
            "a",
            "b",
            "c",
            "d",
            "e",
            "f",
            "日",
            "本",
            "left",
            "right",
            "up",
            "down",
            "home",
            "end",
            "backspace",
            "delete",
        ];
        let mut seed = 1u32;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) as usize % n
        };
        let edge = format!("\x1b[25;1H{}", "=".repeat(80));
        for before in ["\x1b[3;5H> ", "\x1b[25;1H> ", "\x1b[25;80H", edge.as_str()] {
            for round in 0..150 {
                let keys: Vec<String> = (0..20 + round * 3).map(|_| KEYS[next(16)].to_string()).collect();
                let (screen, col, line) = typed(before, &keys);
                let clean: Vec<String> = line.chars().map(String::from).collect();
                let (want, want_col, _) = typed(before, &clean);
                assert_eq!(screen, want, "{before:?} {keys:?}");
                assert_eq!(col, want_col, "{before:?} {keys:?}");
            }
        }
    }

    /// A line taller than the screen: only what is visible can be edited.
    #[test]
    fn a_line_taller_than_the_screen() {
        let mirror = Mirror::new();
        let emit = |s: &str| {
            mirror.write(s.as_bytes());
            Ok::<(), ()>(())
        };
        let mut editor = Editor::new(&emit, &mirror, 3000).unwrap();
        for _ in 0..2500 {
            editor.key("a").unwrap();
        }
        for k in ["home", "left", "backspace", "X", "up", "delete", "Y"] {
            editor.key(k).unwrap();
        }
        assert!(editor.start.0 < 0);
        let line = editor.finish().unwrap();
        assert_eq!((line.len(), line.find('X').is_some_and(|i| i > 0)), (2501, true), "{line}");
    }
}
