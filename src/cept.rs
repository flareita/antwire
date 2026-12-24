//! Videotex pages. `show` turns a `.cept` file into a 40 by 24 page drawn
//! with ANSI colors in the middle of the screen, and a `.vdt` file into a
//! Minitel page of 40 by 25, its service row included.
//!
//! `.cept` is the CEPT format (T/CD 06-01) of Prestel, Videotel and
//! Bildschirmtext, profiles 3 and 1. `.vdt` is the Minitel one, profile 2
//! (Teletel), the format of the pages made with miedit and the like.
//!
//! What a page may use: text, cursor moves and positioning, repetition,
//! the four character sets with their shifts, accents of the supplementary
//! set, block mosaics and the colors of serial and parallel attributes.
//! Mosaics become the block sextants of Unicode, the same 2 by 3 cells.
//! Ignored: redefined characters (DRCS), palettes, sizes, flashing and
//! separated mosaics, which are drawn joined.

const COLS: usize = 40;
const ROWS: usize = 24;
/// The page sits in the middle of the 80 columns of a visit.
const LEFT: usize = 21;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Set {
    Primary,
    Mosaic,
    Supplementary,
    Smooth,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Cell {
    ch: char,
    fg: u8,
    bg: u8,
}

const BLANK: Cell = Cell { ch: ' ', fg: 7, bg: 0 };

struct Page {
    cells: [[Cell; COLS]; ROWS],
    row: usize,
    col: usize,
    fg: u8,
    bg: u8,
    /// Serial attributes take a cell and end with the row. Parallel ones
    /// take none and last until changed.
    serial: bool,
    /// Serial mode after a mosaic color: codes of the mosaic set.
    mosaic: bool,
    conceal: bool,
    hold: bool,
    held: char,
    sets: [Set; 4],
    left: usize,
    right: usize,
    single: Option<usize>,
    /// A diacritic of the supplementary set waits for its letter.
    accent: Option<u8>,
    last: char,
}

impl Page {
    fn new() -> Page {
        Page {
            cells: [[BLANK; COLS]; ROWS],
            row: 0,
            col: 0,
            fg: 7,
            bg: 0,
            serial: true,
            mosaic: false,
            conceal: false,
            hold: false,
            held: ' ',
            sets: [Set::Primary, Set::Mosaic, Set::Supplementary, Set::Smooth],
            left: 0,
            right: 2,
            single: None,
            accent: None,
            last: ' ',
        }
    }

    fn clear(&mut self) {
        let serial = self.serial;
        *self = Page::new();
        self.serial = serial;
    }

    /// Serial attributes start again at every row.
    fn row_start(&mut self) {
        if self.serial {
            self.fg = 7;
            self.bg = 0;
            self.mosaic = false;
            self.conceal = false;
            self.hold = false;
            self.held = ' ';
        }
    }

    fn goto(&mut self, row: usize, col: usize) {
        let new_row = row % ROWS != self.row;
        self.row = row % ROWS;
        self.col = col.min(COLS - 1);
        if new_row {
            self.row_start();
        }
    }

    fn put(&mut self, ch: char) {
        let fg = if self.conceal { self.bg } else { self.fg };
        self.cells[self.row][self.col] = Cell { ch, fg, bg: self.bg };
        self.last = ch;
        if self.col + 1 < COLS {
            self.col += 1;
        } else {
            self.goto(self.row + 1, 0);
        }
    }

    /// A serial attribute fills its cell with a space, or with the last
    /// mosaic while mosaics are held.
    fn attribute(&mut self, code: u8) {
        if !self.serial {
            match code {
                0x80..=0x87 => self.fg = code - 0x80,
                0x90..=0x97 => self.bg = code - 0x90,
                0x98 => self.conceal = true,
                0x9f => self.conceal = false,
                _ => {}
            }
            return;
        }
        match code {
            0x80..=0x87 => {
                self.fg = code - 0x80;
                self.mosaic = false;
                self.conceal = false;
            }
            0x90..=0x97 => {
                self.fg = code - 0x90;
                self.mosaic = true;
                self.conceal = false;
            }
            0x98 => self.conceal = true,
            0x9c => self.bg = 0,
            0x9d => self.bg = self.fg,
            0x9e => self.hold = true,
            0x9f => self.hold = false,
            _ => {}
        }
        let ch = if self.hold && self.mosaic { self.held } else { ' ' };
        let last = self.last;
        self.put(ch);
        self.last = last;
    }

    /// A code from 0x20 to 0x7f in the set it was invoked from.
    fn code(&mut self, set: Set, c: u8) {
        let set = if set == Set::Primary && self.mosaic { Set::Mosaic } else { set };
        match set {
            Set::Primary => {
                if c == 0x7f {
                    return;
                }
                let ch = c as char;
                let ch = match self.accent.take() {
                    Some(a) => compose(a, ch),
                    None => ch,
                };
                self.put(ch);
            }
            Set::Mosaic => match c {
                0x40..=0x5f => self.put(c as char),
                _ => {
                    let ch = sextant((c & 0x1f) | if c & 0x40 != 0 { 0x20 } else { 0 });
                    self.held = ch;
                    self.put(ch);
                }
            },
            Set::Supplementary => match c {
                0x41..=0x4f => self.accent = Some(c),
                _ => self.put(supplementary(c)),
            },
            Set::Smooth => self.put(if c == 0x20 { ' ' } else { '▒' }),
        }
    }

    fn graphic(&mut self, c: u8, right: bool) {
        let slot = self.single.take().unwrap_or(if right { self.right } else { self.left });
        self.code(self.sets[slot], c & 0x7f);
    }

    fn run(&mut self, b: &[u8]) {
        let mut i = 0;
        let at = |i: usize| b.get(i).copied().unwrap_or(0);
        while i < b.len() {
            let c = b[i];
            i += 1;
            match c {
                0x08 => {
                    if self.col > 0 {
                        self.col -= 1;
                    } else {
                        self.goto(self.row + ROWS - 1, COLS - 1);
                    }
                }
                0x09 => {
                    if self.col + 1 < COLS {
                        self.col += 1;
                    } else {
                        self.goto(self.row + 1, 0);
                    }
                }
                0x0a => self.goto(self.row + 1, self.col),
                0x0b => self.goto(self.row + ROWS - 1, self.col),
                0x0c => self.clear(),
                0x0d => self.col = 0,
                0x0e => self.left = 1,
                0x0f => self.left = 0,
                0x12 => {
                    let n = (at(i) & 0x3f) as usize;
                    i += 1;
                    let ch = self.last;
                    for _ in 0..n {
                        self.put(ch);
                    }
                }
                0x18 => {
                    for col in self.col..COLS {
                        self.cells[self.row][col] = Cell { ch: ' ', fg: self.fg, bg: self.bg };
                    }
                }
                0x19 => self.single = Some(2),
                0x1d => self.single = Some(3),
                0x1e => self.goto(0, 0),
                0x1f => {
                    let r = at(i);
                    if (0x41..=0x58).contains(&r) {
                        let col = at(i + 1).saturating_sub(0x41) as usize;
                        self.goto((r - 0x41) as usize, col);
                        i += 2;
                    } else {
                        // A definition (characters, colors, formats): up
                        // to the next unit separator.
                        while i < b.len() && b[i] != 0x1f {
                            i += 1;
                        }
                    }
                }
                0x1b => {
                    let n = at(i);
                    i += 1;
                    match n {
                        0x28..=0x2b => {
                            let f = at(i);
                            i += 1;
                            if f == 0x20 {
                                // A set of redefined characters: drawn as
                                // shades, their shapes are not kept.
                                i += 1;
                                self.sets[(n - 0x28) as usize] = Set::Smooth;
                                continue;
                            }
                            let set = match f {
                                0x40 => Some(Set::Primary),
                                0x63 => Some(Set::Mosaic),
                                0x62 => Some(Set::Supplementary),
                                0x64 => Some(Set::Smooth),
                                _ => None,
                            };
                            if let Some(s) = set {
                                self.sets[(n - 0x28) as usize] = s;
                            }
                        }
                        0x6e => self.left = 2,
                        0x6f => self.left = 3,
                        0x7e => self.right = 1,
                        0x7d => self.right = 2,
                        0x7c => self.right = 3,
                        0x22 => {
                            match at(i) {
                                0x40 => self.serial = true,
                                0x41 => self.serial = false,
                                _ => {}
                            }
                            i += 1;
                        }
                        0x23 => i += 2,
                        0x5b => i = skip_csi(b, i),
                        0x40..=0x5f => self.attribute(n + 0x40),
                        _ => {}
                    }
                }
                0x9b => i = skip_csi(b, i),
                0x80..=0x9f => self.attribute(c),
                0x20..=0x7f => self.graphic(c, false),
                0xa0..=0xff => self.graphic(c, true),
                _ => {}
            }
        }
    }

    fn ansi(&self) -> String {
        draw(&self.cells)
    }
}

/// Draws rows of cells from the top of the screen, in the middle of it.
fn draw(rows: &[[Cell; COLS]]) -> String {
    let mut out = String::from("\x1b[0m");
    for (r, row) in rows.iter().enumerate() {
        out += &format!("\x1b[{};{}H", r + 1, LEFT);
        let mut now = None;
        for cell in row {
            if now != Some((cell.fg, cell.bg)) {
                let fg = if cell.fg == 0 { 30 } else { 90 + cell.fg as u32 };
                out += &format!("\x1b[{};{}m", fg, 40 + cell.bg as u32);
                now = Some((cell.fg, cell.bg));
            }
            out.push(cell.ch);
        }
    }
    out + "\x1b[0m"
}

/// Rows of a Minitel screen: 0 is the service row, 1 to 24 the page.
const MINITEL_ROWS: usize = 25;

/// A Minitel page (STUM 1B). Unlike CEPT a background waits for a
/// delimiter, a space or a mosaic, and attributes start again only at US,
/// RS and FF, never at the end of a row.
struct Minitel {
    cells: [[Cell; COLS]; MINITEL_ROWS],
    row: usize,
    col: usize,
    fg: u8,
    bg: u8,
    /// A background, or masking, set but not yet started by a delimiter.
    next_bg: Option<u8>,
    next_conceal: Option<bool>,
    conceal: bool,
    inverse: bool,
    mosaic: bool,
    supplementary: bool,
    accent: Option<u8>,
    /// The last code shown and whether it was a mosaic, for REP.
    last: Option<(u8, bool)>,
}

impl Minitel {
    fn new() -> Minitel {
        Minitel {
            cells: [[BLANK; COLS]; MINITEL_ROWS],
            row: 1,
            col: 0,
            fg: 7,
            bg: 0,
            next_bg: None,
            next_conceal: None,
            conceal: false,
            inverse: false,
            mosaic: false,
            supplementary: false,
            accent: None,
            last: None,
        }
    }

    /// US, RS and FF start the attributes again, in the letters.
    fn reset(&mut self) {
        self.fg = 7;
        self.bg = 0;
        self.next_bg = None;
        self.next_conceal = None;
        self.conceal = false;
        self.inverse = false;
        self.mosaic = false;
        self.supplementary = false;
        self.accent = None;
    }

    /// A space or a mosaic starts what the serial attributes asked.
    fn delimiter(&mut self) {
        if let Some(bg) = self.next_bg.take() {
            self.bg = bg;
        }
        if let Some(c) = self.next_conceal.take() {
            self.conceal = c;
        }
    }

    fn put(&mut self, ch: char) {
        let (fg, bg) = if self.inverse { (self.bg, self.fg) } else { (self.fg, self.bg) };
        let ch = if self.conceal { ' ' } else { ch };
        self.cells[self.row][self.col] = Cell { ch, fg, bg };
        if self.col + 1 < COLS {
            self.col += 1;
        } else if self.row > 0 {
            self.col = 0;
            self.row = if self.row == 24 { 1 } else { self.row + 1 };
        }
    }

    fn code(&mut self, c: u8, mosaic: bool) {
        if mosaic {
            self.delimiter();
            // Every code is a mosaic: bit 0x20 does not count, 0x40 is the
            // bottom right cell, so 0x5f and 0x7f are both the full block.
            self.put(sextant((c & 0x1f) | if c & 0x40 != 0 { 0x20 } else { 0 }));
        } else if self.supplementary {
            self.supplementary = false;
            match c {
                0x41..=0x4f => {
                    self.accent = Some(c);
                    return;
                }
                _ => self.put(supplementary(c)),
            }
        } else {
            match c {
                0x20 => {
                    self.delimiter();
                    self.put(' ');
                }
                // DEL fills the cell with the color of the letters.
                0x7f => self.put('█'),
                _ => {
                    let ch = match self.accent.take() {
                        Some(a) => compose(a, c as char),
                        None => c as char,
                    };
                    self.put(ch);
                }
            }
        }
        self.last = Some((c, mosaic));
    }

    fn run(&mut self, b: &[u8]) {
        // Minitel bytes have 7 bits: a parity bit is dropped.
        let at = |i: usize| b.get(i).map_or(0, |x| x & 0x7f);
        let mut i = 0;
        while i < b.len() {
            let c = b[i] & 0x7f;
            i += 1;
            match c {
                0x08 if self.row > 0 => {
                    if self.col > 0 {
                        self.col -= 1;
                    } else {
                        self.col = COLS - 1;
                        self.row = if self.row == 1 { 24 } else { self.row - 1 };
                    }
                }
                0x09 if self.row > 0 => {
                    if self.col + 1 < COLS {
                        self.col += 1;
                    } else {
                        self.col = 0;
                        self.row = if self.row == 24 { 1 } else { self.row + 1 };
                    }
                }
                0x0a => self.row = if self.row == 0 || self.row == 24 { 1 } else { self.row + 1 },
                0x0b if self.row > 0 => self.row = if self.row == 1 { 24 } else { self.row - 1 },
                0x0c => {
                    for row in &mut self.cells[1..] {
                        *row = [BLANK; COLS];
                    }
                    (self.row, self.col) = (1, 0);
                    self.reset();
                }
                0x0d => self.col = 0,
                0x0e => {
                    self.mosaic = true;
                    self.inverse = false;
                }
                0x0f => self.mosaic = false,
                0x12 => {
                    let n = at(i) & 0x3f;
                    i += 1;
                    if let Some((code, mosaic)) = self.last {
                        for _ in 0..n {
                            self.code(code, mosaic);
                        }
                    }
                }
                0x13 => i += 1,
                0x18 => {
                    let (fg, bg) = (self.fg, self.bg);
                    for col in self.col..COLS {
                        self.cells[self.row][col] = Cell { ch: ' ', fg, bg };
                    }
                }
                0x19 if !self.mosaic => self.supplementary = true,
                0x1a => self.put('█'),
                0x1e => {
                    (self.row, self.col) = (1, 0);
                    self.reset();
                }
                0x1f => {
                    let (r, k) = (at(i), at(i + 1));
                    i += 2;
                    if r >= 0x40 && k >= 0x40 {
                        let (r, k) = ((r & 0x3f) as usize, (k & 0x3f) as usize);
                        if r < MINITEL_ROWS && (1..=COLS).contains(&k) {
                            (self.row, self.col) = (r, k - 1);
                            self.reset();
                        }
                    }
                }
                0x1b => {
                    let n = at(i);
                    i += 1;
                    match n {
                        0x40..=0x47 => self.fg = n - 0x40,
                        0x50..=0x57 => self.next_bg = Some(n - 0x50),
                        0x58 => self.next_conceal = Some(true),
                        0x5f => self.next_conceal = Some(false),
                        0x5c => self.inverse = false,
                        0x5d if !self.mosaic => self.inverse = true,
                        0x5b => i = self.csi(b, i),
                        // PRO1, PRO2, PRO3 and the like: commands for the
                        // terminal, nothing to show.
                        0x35..=0x37 | 0x39 => i += 1,
                        0x3a => i += 2,
                        0x3b => i += 3,
                        0x23 => i += 2,
                        0x28 | 0x29 => i += if at(i) == 0x20 { 2 } else { 1 },
                        // Transparency, up to ESC 2/15 3/15.
                        0x25 => {
                            while i < b.len() && !b[i..].starts_with(&[0x1b, 0x2f, 0x3f]) {
                                i += 1;
                            }
                            i += 3;
                        }
                        _ => {}
                    }
                }
                0x20..=0x7f => {
                    let mosaic = self.mosaic;
                    self.code(c, mosaic);
                }
                _ => {}
            }
        }
    }

    /// CSI: cursor moves and positioning. The rest is skipped.
    fn csi(&mut self, b: &[u8], mut i: usize) -> usize {
        let mut args = vec![0usize];
        while i < b.len() {
            let c = b[i] & 0x7f;
            i += 1;
            match c {
                b'0'..=b'9' => {
                    let last = args.last_mut().expect("never empty");
                    *last = (*last * 10 + (c - b'0') as usize).min(99);
                }
                b';' => args.push(0),
                0x40..=0x7e => {
                    let n = args[0].max(1);
                    if self.row > 0 {
                        match c {
                            b'A' => self.row = self.row.saturating_sub(n).max(1),
                            b'B' => self.row = (self.row + n).min(24),
                            b'C' => self.col = (self.col + n).min(COLS - 1),
                            b'D' => self.col = self.col.saturating_sub(n),
                            b'H' => {
                                self.row = args[0].clamp(1, 24);
                                self.col = args.get(1).copied().unwrap_or(1).clamp(1, COLS) - 1;
                            }
                            _ => {}
                        }
                    }
                    return i;
                }
                0x20..=0x2f | 0x3c..=0x3f => {}
                _ => return i - 1,
            }
        }
        i
    }
}

/// The Minitel page of a `.vdt` file, ready for the screen.
pub fn minitel_to_ansi(bytes: &[u8]) -> String {
    let mut page = Minitel::new();
    page.run(bytes);
    draw(&page.cells)
}

/// Past a control sequence: parameters up to the final byte.
fn skip_csi(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && !(0x40..=0x7e).contains(&b[i]) {
        i += 1;
    }
    i + 1
}

/// The block sextant with these cells set: 1 top left, 2 top right, 4 and
/// 8 the middle row, 16 and 32 the bottom row.
fn sextant(v: u8) -> char {
    match v {
        0 => ' ',
        21 => '▌',
        42 => '▐',
        63 => '█',
        _ => {
            let skip = (v > 21) as u32 + (v > 42) as u32;
            char::from_u32(0x1FB00 + v as u32 - 1 - skip).unwrap_or('?')
        }
    }
}

/// A letter with the diacritic of the supplementary set before it.
fn compose(accent: u8, base: char) -> char {
    let table = match accent {
        0x41 => "aàeèiìoòuùAÀEÈIÌOÒUÙ",
        0x42 => "aáeéiíoóuúyýAÁEÉIÍOÓUÚYÝ",
        0x43 => "aâeêiîoôuûAÂEÊIÎOÔUÛ",
        0x44 => "aãnñoõAÃNÑOÕ",
        0x48 => "aäeëiïoöuüyÿAÄEËIÏOÖUÜ",
        0x4a => "aåAÅ",
        0x4b => "cçCÇ",
        _ => "",
    };
    let chars: Vec<char> = table.chars().collect();
    chars.chunks(2).find(|p| p[0] == base).map(|p| p[1]).unwrap_or(base)
}

/// The symbols of the supplementary set.
fn supplementary(c: u8) -> char {
    match c {
        0x21 => '¡',
        0x22 => '¢',
        0x23 => '£',
        0x24 => '$',
        0x25 => '¥',
        0x26 => '#',
        0x27 => '§',
        0x28 => '¤',
        0x2b => '«',
        0x2c => '←',
        0x2d => '↑',
        0x2e => '→',
        0x2f => '↓',
        0x30 => '°',
        0x31 => '±',
        0x32 => '²',
        0x33 => '³',
        0x34 => '×',
        0x35 => 'µ',
        0x36 => '¶',
        0x37 => '·',
        0x38 => '÷',
        0x3b => '»',
        0x3c => '¼',
        0x3d => '½',
        0x3e => '¾',
        0x3f => '¿',
        0x50 => '―',
        0x51 => '¹',
        0x52 => '®',
        0x53 => '©',
        0x54 => '™',
        0x55 => '♪',
        0x6a => 'Œ',
        0x7a => 'œ',
        0x7b => 'ß',
        _ => ' ',
    }
}

/// The page of a `.cept` file, ready for the screen.
pub fn to_ansi(bytes: &[u8]) -> String {
    let mut page = Page::new();
    page.run(bytes);
    page.ansi()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(b: &[u8]) -> Page {
        let mut p = Page::new();
        p.run(b);
        p
    }

    fn text(p: &Page, row: usize) -> String {
        p.cells[row].iter().map(|c| c.ch).collect::<String>().trim_end().to_string()
    }

    #[test]
    fn sextants_are_the_unicode_ones() {
        assert_eq!(sextant(1), '\u{1FB00}');
        assert_eq!(sextant(20), '\u{1FB13}');
        assert_eq!(sextant(22), '\u{1FB14}');
        assert_eq!(sextant(62), '\u{1FB3B}');
        assert_eq!((sextant(0), sextant(21), sextant(42), sextant(63)), (' ', '▌', '▐', '█'));
        let all: std::collections::HashSet<char> = (0..64).map(sextant).collect();
        assert_eq!(all.len(), 64);
    }

    #[test]
    fn text_goes_where_the_page_says() {
        let p = page(b"\x0cCiao\x1f\x43\x45mondo\x1e!");
        assert_eq!(text(&p, 0), "!iao");
        assert_eq!(text(&p, 2), "    mondo");
        // Past the last column the text goes on in the next row.
        let p = page(b"\x1f\x41\x67ab");
        assert_eq!(p.cells[0][38].ch, 'a');
        assert_eq!(p.cells[0][39].ch, 'b');
        let p = page(b"\x1f\x41\x68abc");
        assert_eq!((p.cells[0][39].ch, p.cells[1][0].ch), ('a', 'b'));
    }

    #[test]
    fn accents_and_repetitions() {
        let p = page(b"citt\x19\x41a \x19\x42e \x19\x23x\x12\x43");
        assert_eq!(text(&p, 0), "città é £xxxx");
    }

    #[test]
    fn serial_attributes_take_a_cell_and_end_with_the_row() {
        // Blue background, yellow text, then a red mosaic full block.
        let p = page(b"\x1b\x44\x1b\x5d\x1b\x43Sole\x1b\x51\x7f\x0d\x0ax");
        assert_eq!(text(&p, 0), "   Sole █");
        let sole = p.cells[0][3];
        assert_eq!((sole.fg, sole.bg), (3, 4));
        let block = p.cells[0][8];
        assert_eq!((block.ch, block.fg, block.bg), ('█', 1, 4));
        let next = p.cells[1][0];
        assert_eq!((next.ch, next.fg, next.bg), ('x', 7, 0));
        // 8-bit attributes are the same.
        assert_eq!(text(&page(b"\x83\x9dA"), 0), "  A");
    }

    #[test]
    fn parallel_attributes_take_no_cell() {
        let p = page(b"\x1b\x22\x41\x81\x94Rosso\x0d\x0ax");
        assert_eq!(text(&p, 0), "Rosso");
        assert_eq!((p.cells[0][0].fg, p.cells[0][0].bg), (1, 4));
        // They last past the row.
        assert_eq!((p.cells[1][0].fg, p.cells[1][0].bg), (1, 4));
    }

    #[test]
    fn mosaics_by_shift_and_definitions_are_skipped() {
        // SO invokes the mosaic set, SI the letters again.
        let p = page(b"\x0e\x21\x7f\x0fA");
        assert_eq!(text(&p, 0), "\u{1FB00}█A");
        // A definition block runs to the next unit separator.
        let p = page(b"\x1f\x26\x20\x22\x41\x42\x1f\x41\x41ok");
        assert_eq!(text(&p, 0), "ok");
        // Control sequences are skipped whole.
        assert_eq!(text(&page(b"\x9b\x31\x3b\x32\x40ok"), 0), "ok");
    }

    #[test]
    fn broken_pages_never_panic() {
        for b in [&b"\x1f"[..], b"\x1b", b"\x1b\x28", b"\x12", b"\x9b\x31", b"\x1f\x58\x7f", b"\x19"] {
            let _ = to_ansi(b);
        }
        let noise: Vec<u8> = (0..20000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        let out = to_ansi(&noise);
        assert!(out.contains("\x1b[24;21H"));
    }

    fn minitel(b: &[u8]) -> Minitel {
        let mut p = Minitel::new();
        p.run(b);
        p
    }

    fn minitel_text(p: &Minitel, row: usize) -> String {
        p.cells[row].iter().map(|c| c.ch).collect::<String>().trim_end().to_string()
    }

    #[test]
    fn minitel_positions_and_rows() {
        // US row col, both from 0x40: row 5, column 25.
        let p = minitel(b"\x0c\x1f\x45\x59A\x1f\x41\x41B");
        assert_eq!(p.cells[5][24].ch, 'A');
        assert_eq!(p.cells[1][0].ch, 'B');
        // Row 0 is the service row and FF keeps it.
        let p = minitel(b"\x1f\x40\x41service\x0cpage");
        assert_eq!(minitel_text(&p, 0), "service");
        assert_eq!(minitel_text(&p, 1), "page");
        // Past column 40 the text goes on in the next row, past 24 in row 1.
        let p = minitel(b"\x1f\x58\x68ab");
        assert_eq!((p.cells[24][39].ch, p.cells[1][0].ch), ('a', 'b'));
        // CSI moves too: row 3, column 7.
        let p = minitel(b"\x1b\x5b\x33\x3b\x37\x48x");
        assert_eq!(p.cells[3][6].ch, 'x');
    }

    #[test]
    fn minitel_backgrounds_wait_for_a_delimiter() {
        // Yellow letters at once, a blue background from the first space.
        let p = minitel(b"\x1b\x43\x1b\x54A B");
        let cells: Vec<(char, u8, u8)> = p.cells[1][..3].iter().map(|c| (c.ch, c.fg, c.bg)).collect();
        assert_eq!(cells, [('A', 3, 0), (' ', 3, 4), ('B', 3, 4)]);
        // A mosaic is a delimiter too, and takes the color of the letters.
        let p = minitel(b"\x1b\x41\x1b\x52\x0e\x7f\x21\x0fx");
        let c = p.cells[1][0];
        assert_eq!((c.ch, c.fg, c.bg), ('█', 1, 2));
        assert_eq!(p.cells[1][1].ch, '\u{1FB00}');
        // Columns 4 and 5 are mosaics too, as on the pages made with miedit.
        let q = minitel(b"\x0e\x5f\x50\x40");
        assert_eq!(minitel_text(&q, 1), "█\u{1FB2D}\u{1FB1E}");
        assert_eq!((p.cells[1][2].ch, p.cells[1][2].bg), ('x', 2));
        // Attributes last past the row and end at US.
        let p = minitel(b"\x1b\x42\x1b\x54 \x0d\x0ay\x1f\x43\x41z");
        assert_eq!((p.cells[2][0].fg, p.cells[2][0].bg), (2, 4));
        assert_eq!((p.cells[3][0].fg, p.cells[3][0].bg), (7, 0));
        // Inverse swaps them, masking hides from its delimiter.
        let p = minitel(b"\x1b\x41\x1b\x5dI\x1b\x5c\x1b\x58 secret");
        assert_eq!((p.cells[1][0].fg, p.cells[1][0].bg), (0, 1));
        assert_eq!(minitel_text(&p, 1), "I");
    }

    #[test]
    fn minitel_accents_repetitions_and_skipped_sequences() {
        let p = minitel(b"caf\x19\x42e \x19\x41a \x19\x23 x\x12\x43");
        assert_eq!(minitel_text(&p, 1), "café à £ xxxx");
        // PRO commands, transparency and DRCS designations show nothing.
        let p = minitel(b"\x1b\x39\x50\x1b\x3b\x51\x31\x32\x1b\x25junk\x1b\x2f\x3f\x1b\x28\x20\x42ok");
        assert_eq!(minitel_text(&p, 1), "ok");
        // A parity bit is dropped.
        assert_eq!(minitel_text(&minitel(&[0xc1, 0x42]), 1), "AB");
    }

    #[test]
    fn broken_minitel_pages_never_panic() {
        for b in
            [&b"\x1f"[..], b"\x1f\x7f\x7f", b"\x1b", b"\x1b\x25", b"\x1b\x5b\x39\x39\x39", b"\x12", b"\x19"]
        {
            let _ = minitel_to_ansi(b);
        }
        let noise: Vec<u8> = (0..20000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        assert!(minitel_to_ansi(&noise).contains("\x1b[25;21H"));
    }

    #[test]
    fn pages_are_drawn_in_the_middle() {
        let out = to_ansi(b"\x0cHi");
        assert!(out.starts_with("\x1b[0m\x1b[1;21H\x1b[97;40mHi"), "{out:?}");
        assert_eq!(out.matches("H").count(), 24 + 1);
    }
}
