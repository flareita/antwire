// Videotel, a room of three videotex pages: an index, the weather and the
// news, all invented.
//
// Videotel was the Italian videotex of the eighties and nineties: pages of
// 40 columns and 24 rows, seven colors and pictures made of mosaic blocks,
// each one cut in 2 by 3 squares. The pages here are real CEPT pages, the
// format of those terminals:
//
//    1.cept    the index
//    2.cept    the weather
//    3.cept    the news
//    pages.py  writes them: change it and run python3 pages.py
//
// show() knows a .cept file by its name and draws the page in the middle
// of the screen. This script only moves between the pages, the way the old
// keypads did: a digit picks a page, *number# goes to any page, # goes to
// the next one.
//
//    antwire check examples/videotel    finds mistakes
//    antwire room examples/videotel     try it, F10 leaves

// How many pages there are: 1.cept to 3.cept.
fn pages() {
    3
}

fn main() {
    // No blinking cursor on the pages.
    print("\x1b[?25l");
    let page = 1;
    loop {
        cls();
        show(`${page}.cept`);
        status("");
        let next = choose(page);
        if next == 0 {
            break;
        }
        page = next;
    }
    cls();
    print("\x1b[?25h");
    at(21, 12);
    color("bright_white");
    print("Collegamento terminato.");
    at(21, 14);
    color("bright_black");
    print("Grazie per aver usato Videotel.\n\n");
    bye();
}

// Waits for the visitor's choice on a page. Gives the page to show next,
// or 0 to leave.
fn choose(page) {
    loop {
        let k = key();
        if k == "esc" || k == "q" {
            return 0;
        }
        if k == "#" || k == "enter" {
            // After the last page the index comes again.
            return if page == pages() { 1 } else { page + 1 };
        }
        if k == "*" {
            let n = star();
            if n != 0 {
                return n;
            }
            continue;
        }
        let n = digit(k);
        if n == 0 {
            return 1;
        }
        if n >= 1 && n <= pages() {
            return n;
        }
    }
}

// *number#: reads the digits after the star up to #. Gives the page, or 0
// when it does not exist or the visitor gave up with Esc.
fn star() {
    let typed = "";
    loop {
        status(`*${typed}`);
        let k = key();
        if k == "#" || k == "enter" {
            break;
        }
        if k == "esc" {
            status("");
            return 0;
        }
        if k == "backspace" && typed != "" {
            typed = typed.sub_string(0, typed.len() - 1);
        } else if digit(k) >= 0 && typed.len() < 3 {
            typed += k;
        }
    }
    let n = if typed == "" { -1 } else { parse_int(typed) };
    if n == 0 {
        return 1;
    }
    if n >= 1 && n <= pages() {
        return n;
    }
    status(`*${typed}#  PAGINA NON DISPONIBILE`);
    0
}

// The number of a digit key, or -1 for any other key.
fn digit(k) {
    switch k {
        "0" => 0,
        "1" => 1,
        "2" => 2,
        "3" => 3,
        "4" => 4,
        "5" => 5,
        "6" => 6,
        "7" => 7,
        "8" => 8,
        "9" => 9,
        _ => -1,
    }
}

// A line under the page, where the old terminals echoed what was typed.
fn status(text) {
    let line = " " + text;
    line.pad(40, ' ');
    at(21, 25);
    color("bright_white", "black");
    print(line);
    at(21, 25);
    color("bright_black", "black");
    if text == "" {
        print(" Esc per uscire");
    }
    color("default");
}
