// -------------------------------------------------------------------------
//  Little helpers used by all the screens. Copy this file in a room of
//  yours: it does not need the others.
// -------------------------------------------------------------------------

// The title bar at the top of every screen:  ░▒▓ Title ▓▒░ ─────────
fn title_bar(text) {
    at(1, 1);
    color("blue");
    print("░▒▓");
    color("bright_white", "blue");
    print(` ${text} `);
    color("blue");
    print("▓▒░ ");
    color("bright_black");
    let line = "";
    line.pad(80 - 8 - text.len() - 1, '─');
    print(line);
    color("default");
}

// The help line at the bottom of every screen.
fn help_line(text) {
    at(1, 25);
    color("bright_black");
    print("  " + text);
}

// Asks a question on the screen and returns the answer without the spaces
// around it.
fn ask(question, max) {
    show_cursor();
    color("bright_white");
    let answer = input(question, max);
    hide_cursor();
    answer.trim();
    answer
}

fn hide_cursor() {
    print("\x1b[?25l");
}

fn show_cursor() {
    print("\x1b[?25h");
}

// Turns a time from now() into "2026-12-18 14:05" (UTC). date() gives the
// parts as a map: year, month, day, hour, minute, second and weekday.
fn stamp(t) {
    let d = date(t);
    `${d.year}-${two(d.month)}-${two(d.day)} ${two(d.hour)}:${two(d.minute)}`
}

// 5 becomes "05".
fn two(n) {
    if n < 10 { `0${n}` } else { `${n}` }
}

// Menus that pick with a digit: the key "1" becomes 0, "2" becomes 1 and
// so on. Any other key, or a digit past the last choice, becomes -1.
fn digit(k, choices) {
    let n = if k.len() == 1 { "123456789".index_of(k) } else { -1 };
    if n < choices { n } else { -1 }
}

// Cuts a long text into lines of at most `width` characters, breaking at
// spaces when it can.
fn wrap(text, width) {
    let result = [];
    let line = "";
    for word in text.split(" ") {
        if word == "" {
            continue;
        }
        // A word longer than a whole line is cut in pieces.
        while word.len() > width {
            if line != "" {
                result.push(line);
                line = "";
            }
            result.push(word.sub_string(0, width));
            word = word.sub_string(width);
        }
        if line == "" {
            line = word;
        } else if line.len() + 1 + word.len() <= width {
            line += " " + word;
        } else {
            result.push(line);
            line = word;
        }
    }
    if line != "" || result.len() == 0 {
        result.push(line);
    }
    result
}

// Shows a long list of lines one screen at a time.
//
// Each line starts with one letter that says how to color it, the letter
// itself is not shown:  H header (yellow), T text (white), D dim (grey).
//
// The arrows, PgUp, PgDn, Home and End scroll. Any other key ends the
// pager and is returned, so the caller decides what it means: "q" to go
// back, "r" to reply, "d" to download...
fn pager(title, body, help, start_at_end) {
    let rows = 21;
    let top = 0;
    let last = if body.len() > rows { body.len() - rows } else { 0 };
    if start_at_end {
        top = last;
    }
    loop {
        hide_cursor();
        cls();
        title_bar(title);
        for r in 0..rows {
            let i = top + r;
            if i >= body.len() {
                break;
            }
            let style = body[i].sub_string(0, 1);
            if style == "H" {
                color("bright_yellow");
            } else if style == "D" {
                color("bright_black");
            } else {
                color("white");
            }
            at(2, r + 3);
            print(body[i].sub_string(1));
        }
        let position = if body.len() == 0 { "empty" } else { `line ${top + 1} of ${body.len()}` };
        help_line(`${help}   [↑↓] scroll   [Q] back   ${position}`);

        let k = key().to_lower();
        if k == "down" || k == "up" {
            if k == "down" && top < last {
                top += 1;
            }
            if k == "up" && top > 0 {
                top -= 1;
            }
        } else if k == "pgdn" || k == " " {
            top = if top + rows < last { top + rows } else { last };
        } else if k == "pgup" {
            top = if top > rows { top - rows } else { 0 };
        } else if k == "home" {
            top = 0;
        } else if k == "end" {
            top = last;
        } else {
            return k;
        }
    }
}
