// =========================================================================
//  WINTER WONDERLANDS, an example BBS room for antwire
// =========================================================================
//
//  It is written in Rhai, a small script language that looks like a mix of
//  Rust and JavaScript. Start here: this file has the main menu and explains
//  the language. Every screen has a file of its own. antwire joins all the
//  .rhai files of the folder, so a function in one can be called from all.
//
//  HOW TO WORK ON IT
//
//    antwire check examples/winter   finds mistakes, with the line number
//    antwire room examples/winter    try the room in your terminal, F10 leaves
//
//  Edit, check, try, repeat. When the room runs on your node, visitors
//  get the new files at their next visit: no restart needed.
//  Write debug("something") anywhere to see a note in the bottom line
//  while you try the room. Visitors never see it.
//
//  FILES OF THE ROOM
//
//    main.rhai        this one, where every visit starts
//    welcome.rhai     the picture, the snow and the menu
//    textfiles.rhai   the text files. Short, a good one to read next
//    page.rhai        one line to the sysop
//    messages.rhai    topics and replies
//    moderation.rhai  new authors wait for the sysop. Off, turn it on there
//    line.rhai        the chat line
//    tools.rhai       title bar, pager and other helpers for all of them
//
//    sysops.txt  who approves the new authors
//    cabin.ans   the welcome picture: text with ANSI colors
//    sky.txt     a map of the picture: '.' is open sky, '#' is drawing
//    texts/      text files visitors can read and download
//    line-banner.txt  the banner of the chat line, plain text
//    data/       made by the room: topics, posts, chat logs, sysop mail
//
//  THE ROOM FUNCTIONS (all of them, see SPEC.md for the details)
//
//    cls()                  clear the screen
//    at(x, y)               move the cursor, x is 1..80 and y is 1..25
//    color("white")         text color, or color("white", "blue") with a
//                           background. Names: black red green yellow blue
//                           magenta cyan white, bright_ in front, default
//    print(text)            write text where the cursor is
//    show("file.ans")       write a whole file, ANSI art included
//    key()                  wait for a key: "a", "enter", "up", "pgdn"...
//    wait(ms)               like key() but gives up after ms milliseconds
//                           and returns "" (good for animations)
//    input(prompt, max)     read a line typed by the visitor
//    read("file.txt")       a text file of the room as a list of lines
//    files("folder")        the names of the files in a folder
//    offer("file")          let the visitor download a file
//    append("f.txt", line)  add a line to data/f.txt
//    lines("f.txt", n)      the last n lines of data/f.txt
//    since("f.txt", pos)    the lines added to data/f.txt after byte pos:
//                           a map with .lines and .next, the pos for next
//                           time. pos -1 means "from now on"
//    join(place, max)       take a numbered seat in a place of the room,
//                           0 if all max seats are taken
//    who(place)             who sits there: .number .name .country
//    leave(place)           give the seat back (leaving the room does too)
//    get(key), set(key, v)  remember small values in data/kv.ini
//    user()                 the visitor: .name (name@digits) .country
//                           .fingerprint
//    sysop()                the host: .name and .here (at the keyboard?)
//    page(text)             one line for the sysop, true if it reached them
//    now()                  the time in seconds since 1970
//    date(t)                that time as a map: .year .month .day .hour
//                           .minute .second .weekday (1 Monday), in UTC
//    time(y, m, d)          the other way, also time(y, m, d, h, min, s)
//    days_in_month(y, m)    28 to 31
//    random(min, max)       a whole number from min to max, both included
//    sqrt(x) round(x) PI()  math, on decimals like 2.5: 7 / 2 is 3,
//                           7.0 / 2 is 3.5
//    bye()                  hang up
//
//  RHAI IN A NUTSHELL
//
//    let n = 5;                 a variable
//    let s = `n is ${n}`;       a string with a value inside (back-ticks)
//    let list = [1, 2, 3];      a list: list[0], list.len(), list.push(4)
//    let m = #{ a: 1 };         a map: m.a
//    fn add(a, b) { a + b }     a function, the last line is the result
//    if n > 3 { } else { }      for i in 0..10 { }      loop { break; }
//
//  Three things that surprise newcomers:
//    * Inside back-tick strings `...` escapes like \n are not translated.
//      Use "..." strings for them.
//    * s.trim() changes s itself and returns nothing. Write s.trim();
//      on its own line, not let t = s.trim();
//    * A function sees only its parameters, never the variables of the
//      code that called it. Pass what it needs.
//
// =========================================================================


// -------------------------------------------------------------------------
//  main() runs once for every visitor. When it ends, the call ends.
// -------------------------------------------------------------------------

fn main() {
    // Count the calls. get() returns "" the very first time.
    let calls = get("calls");
    let visit = if calls == "" { 1 } else { parse_int(calls) + 1 };
    set("calls", `${visit}`);

    // The map of the sky, one string per row of the picture.
    let sky = read("sky.txt");

    // The main menu: show the welcome screen, then do what the key says.
    loop {
        let k = welcome(sky, visit);
        k = k.to_lower();
        if k == "m" {
            message_base();
        } else if k == "t" {
            textfiles();
        } else if k == "c" {
            chat_line();
        } else if k == "p" {
            page_sysop();
        } else if k == "a" && is_sysop() {
            approve();
        } else if k == "g" || k == "q" || k == "esc" {
            goodbye();
        }
        // Any other key: draw the welcome screen again.
    }
}
