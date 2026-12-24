//! Shows a BBS room in the terminal.
//!
//! Room output never reaches the real terminal: it goes through a virtual
//! 80x25 screen and only characters, the 16 base colors and bold are drawn.

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::style::{
    Attribute, Color, Print, ResetColor, SetAttribute, SetBackgroundColor, SetForegroundColor,
};
use crossterm::{cursor, execute, queue, terminal};
use std::io::Write;
use std::num::NonZeroU16;
use std::sync::mpsc::{Receiver, Sender, SyncSender, TryRecvError};
use std::time::Duration;

pub const COLS: u16 = 80;

/// Asks the terminal to grow to at least 80 columns and `rows` rows, and
/// gives it its size back when dropped. A terminal that refuses keeps its
/// size. Windows is left alone: there the call would also cut the buffer
/// and its scrollback.
pub struct Fit {
    old: Option<(u16, u16)>,
}

impl Fit {
    pub fn new(rows: u16) -> Fit {
        let none = Fit { old: None };
        let Ok((w, h)) = terminal::size() else { return none };
        if cfg!(windows) || (w >= COLS && h >= rows) {
            return none;
        }
        if execute!(std::io::stdout(), terminal::SetSize(w.max(COLS), h.max(rows))).is_err() {
            return none;
        }
        // The terminal grows at once or never.
        let start = std::time::Instant::now();
        while start.elapsed() < Duration::from_millis(300) {
            if terminal::size().is_ok_and(|s| s != (w, h)) {
                return Fit { old: Some((w, h)) };
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        none
    }
}

impl Drop for Fit {
    fn drop(&mut self) {
        if let Some((w, h)) = self.old {
            let _ = execute!(std::io::stdout(), terminal::SetSize(w, h));
        }
    }
}

/// The size of a terminal too small for what it shows, as a short note.
pub fn too_small(rows: u16) -> Option<String> {
    let (w, h) = terminal::size().ok()?;
    (w < COLS || h < rows).then(|| format!("window {w}x{h}, rooms need {COLS}x{rows}"))
}

/// What the viewer shows.
pub enum Feed {
    /// Output of the room.
    Bytes(Vec<u8>),
    /// A message for the status line, such as transfer progress.
    Status(String),
    /// A yes or no question in the status line. The answer key stays local.
    Ask { question: String, answer: Sender<bool> },
    /// The room closed.
    End,
}

/// What the status line shows, most urgent first.
struct Bar<'a> {
    title: &'a str,
    ended: bool,
    question: Option<&'a str>,
    note: Option<&'a str>,
    /// The window is too small: said until it grows.
    small: Option<&'a str>,
}
pub const ROWS: u16 = 25;

/// The screen of a room, the same for the visitor who sees it and for the
/// host who edits a line on it.
pub fn emulator() -> vt100::Parser {
    vt100::Parser::new(NonZeroU16::new(ROWS).unwrap(), NonZeroU16::new(COLS).unwrap(), 0)
}

/// Name of a key as sent in BbsKey, or None for keys kept local.
pub fn key_name(code: KeyCode, mods: KeyModifiers) -> Option<String> {
    Some(match code {
        KeyCode::Char(c) if !mods.contains(KeyModifiers::CONTROL) && !mods.contains(KeyModifiers::ALT) => {
            c.to_string()
        }
        KeyCode::Enter => "enter".into(),
        KeyCode::Esc => "esc".into(),
        KeyCode::Tab => "tab".into(),
        KeyCode::Backspace => "backspace".into(),
        KeyCode::Delete => "delete".into(),
        KeyCode::Up => "up".into(),
        KeyCode::Down => "down".into(),
        KeyCode::Left => "left".into(),
        KeyCode::Right => "right".into(),
        KeyCode::Home => "home".into(),
        KeyCode::End => "end".into(),
        KeyCode::PageUp => "pgup".into(),
        KeyCode::PageDown => "pgdn".into(),
        _ => return None,
    })
}

/// The accent of antwire's own interface. Color 208 of the 256 color
/// palette, which every current terminal has. Rooms keep the 16 base colors.
pub const ORANGE: Color = Color::AnsiValue(208);

/// One of the 16 base colors, or the terminal default for anything else.
pub fn color(c: vt100::Color, bold: bool) -> Color {
    match c {
        vt100::Color::Idx(i) if i < 16 => {
            // Classic art uses bold for bright colors.
            let i = if bold && i < 8 { i + 8 } else { i };
            [
                Color::Black,
                Color::DarkRed,
                Color::DarkGreen,
                Color::DarkYellow,
                Color::DarkBlue,
                Color::DarkMagenta,
                Color::DarkCyan,
                Color::Grey,
                Color::DarkGrey,
                Color::Red,
                Color::Green,
                Color::Yellow,
                Color::Blue,
                Color::Magenta,
                Color::Cyan,
                Color::White,
            ][i as usize]
        }
        vt100::Color::Default if bold => Color::White,
        _ => Color::Reset,
    }
}

struct Guard;

impl Guard {
    fn new() -> Result<Guard> {
        crate::log::screen_taken();
        terminal::enable_raw_mode()?;
        execute!(std::io::stdout(), terminal::EnterAlternateScreen, cursor::Hide)?;
        Ok(Guard)
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = execute!(std::io::stdout(), ResetColor, cursor::Show, terminal::LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

fn draw(screen: &vt100::Screen, bar: &Bar) -> Result<()> {
    let Bar { title, ended, question, note, small } = *bar;
    // In a short window the status goes in its last row, over the room.
    let height = terminal::size().map_or(ROWS + 1, |(_, h)| h.max(1));
    let bar_row = ROWS.min(height - 1);
    let mut out = std::io::stdout().lock();
    queue!(out, cursor::Hide)?;
    for row in 0..bar_row {
        queue!(out, cursor::MoveTo(0, row))?;
        // Colors are sent only when they change, text goes out in runs.
        let mut current: Option<(Color, Color)> = None;
        let mut run = String::new();
        let mut col = 0;
        while col < COLS {
            let Some(cell) = screen.cell(row, col) else { break };
            if cell.is_wide_continuation() {
                col += 1;
                continue;
            }
            let (mut fg, mut bg) = (color(cell.fgcolor(), cell.bold()), color(cell.bgcolor(), false));
            if cell.inverse() {
                std::mem::swap(&mut fg, &mut bg);
            }
            if current != Some((fg, bg)) {
                queue!(out, Print(std::mem::take(&mut run)), SetForegroundColor(fg), SetBackgroundColor(bg))?;
                current = Some((fg, bg));
            }
            // Keep only printable text: the room cannot smuggle escapes here.
            let text: String = cell.contents().chars().filter(|c| !c.is_control()).collect();
            run.push_str(if text.is_empty() { " " } else { &text });
            col += if cell.is_wide() { 2 } else { 1 };
        }
        queue!(out, Print(run))?;
    }
    let (status, bg) = match (question, note) {
        (Some(q), _) => (format!(" {q} [y/n] "), Color::Yellow),
        _ if ended => (format!(" {title} · the room closed, press any key "), Color::Grey),
        (None, Some(n)) => (format!(" {n} "), ORANGE),
        (None, None) => match small {
            Some(s) => (format!(" {s} · F10 leaves "), ORANGE),
            None => (format!(" {title} · F10 leaves "), Color::Grey),
        },
    };
    let status: String = status.chars().filter(|c| !c.is_control()).take(COLS as usize).collect();
    queue!(
        out,
        cursor::MoveTo(0, bar_row),
        SetAttribute(Attribute::Reset),
        SetForegroundColor(Color::Black),
        SetBackgroundColor(bg),
        Print(format!("{status:<width$}", width = COLS as usize)),
        ResetColor
    )?;
    if !ended && question.is_none() && !screen.hide_cursor() {
        let (r, c) = screen.cursor_position();
        if r < bar_row {
            queue!(out, cursor::MoveTo(c.min(COLS - 1), r), cursor::Show)?;
        }
    }
    out.flush()?;
    Ok(())
}

/// Runs until the visitor presses F10 or the room closes and a key is pressed.
pub fn view(feed: Receiver<Feed>, keys: SyncSender<String>, title: &str) -> Result<()> {
    // Dropped last: the size comes back after the screen.
    let _fit = Fit::new(ROWS + 1);
    let _guard = Guard::new()?;
    let mut small = too_small(ROWS + 1);
    execute!(std::io::stdout(), terminal::Clear(terminal::ClearType::All))?;
    let mut parser = emulator();
    let mut ended = false;
    let mut dirty = true;
    let mut note: Option<String> = None;
    let mut asks: std::collections::VecDeque<(String, Sender<bool>)> = Default::default();
    loop {
        loop {
            match feed.try_recv() {
                Ok(Feed::Bytes(bytes)) => parser.process(&bytes),
                Ok(Feed::Status(s)) => note = Some(s),
                Ok(Feed::Ask { question, answer }) => asks.push_back((question, answer)),
                Ok(Feed::End) | Err(TryRecvError::Disconnected) => {
                    ended = true;
                    asks.clear();
                }
                Err(TryRecvError::Empty) => break,
            }
            dirty = true;
            if ended {
                break;
            }
        }
        if dirty {
            let bar = Bar {
                title,
                ended,
                question: asks.front().map(|(q, _)| q.as_str()),
                note: note.as_deref(),
                small: small.as_deref(),
            };
            draw(parser.screen(), &bar)?;
            dirty = false;
        }
        if event::poll(Duration::from_millis(20))? {
            match event::read()? {
                // Windows also reports releases, only presses count.
                Event::Key(k) if k.kind != KeyEventKind::Release => {
                    if ended || k.code == KeyCode::F(10) {
                        return Ok(());
                    }
                    if !asks.is_empty() {
                        let yes = match k.code {
                            KeyCode::Char('y' | 'Y') => Some(true),
                            KeyCode::Char('n' | 'N') | KeyCode::Esc => Some(false),
                            _ => None,
                        };
                        if let Some(yes) = yes
                            && let Some((_, answer)) = asks.pop_front()
                        {
                            let _ = answer.send(yes);
                            dirty = true;
                        }
                        continue;
                    }
                    if let Some(name) = key_name(k.code, k.modifiers) {
                        // A full queue drops the key rather than freeze the screen.
                        let _ = keys.try_send(name);
                    }
                }
                Event::Resize(..) => {
                    execute!(std::io::stdout(), terminal::Clear(terminal::ClearType::All))?;
                    small = too_small(ROWS + 1);
                    dirty = true;
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_named() {
        assert_eq!(key_name(KeyCode::Char('a'), KeyModifiers::NONE).as_deref(), Some("a"));
        assert_eq!(key_name(KeyCode::Char('A'), KeyModifiers::SHIFT).as_deref(), Some("A"));
        assert_eq!(key_name(KeyCode::Enter, KeyModifiers::NONE).as_deref(), Some("enter"));
        assert_eq!(key_name(KeyCode::Char('c'), KeyModifiers::CONTROL), None);
        assert_eq!(key_name(KeyCode::F(1), KeyModifiers::NONE), None);
    }

    #[test]
    fn escapes_stay_in_the_virtual_screen() {
        // Title change, clipboard write and 256 colors: none of them survive.
        let mut p = emulator();
        p.process(b"\x1b]0;pwned\x07\x1b]52;c;ZXZpbA==\x07\x1b[38;5;200mA\x1b[1;31mB");
        let s = p.screen();
        assert_eq!(s.cell(0, 0).unwrap().contents(), "A");
        assert_eq!(color(s.cell(0, 0).unwrap().fgcolor(), false), Color::Reset);
        assert_eq!(color(s.cell(0, 1).unwrap().fgcolor(), true), Color::Red);
    }
}
