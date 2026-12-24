// -------------------------------------------------------------------------
//  Textfiles: every file in the texts folder. Add a file there and it
//  shows up, no change to the script needed. The first line of each file
//  is used as its description.
// -------------------------------------------------------------------------

fn textfiles() {
    loop {
        let names = files("texts");
        hide_cursor();
        cls();
        title_bar("Textfiles");
        for i in 0..names.len() {
            if i >= 9 {
                break;
            }
            let text = read(`texts/${names[i]}`);
            let about = if text.len() > 0 { text[0] } else { "" };
            at(3, i * 2 + 4);
            color("bright_yellow");
            print(`${i + 1}  `);
            color("bright_white");
            print(names[i]);
            at(6, i * 2 + 5);
            color("bright_black");
            print(about);
        }
        help_line("[1-9] read   [Q] back");

        let k = key().to_lower();
        let n = digit(k, names.len());
        if n >= 0 {
            read_textfile(names[n]);
        } else if k == "q" || k == "esc" {
            return;
        }
    }
}

fn read_textfile(name) {
    // Lines longer than the screen are wrapped.
    let body = [];
    for l in read(`texts/${name}`) {
        if l.len() <= 76 {
            body.push("T" + l);
        } else {
            for part in wrap(l, 76) {
                body.push("T" + part);
            }
        }
    }
    loop {
        let k = pager(name, body, "[D] download", false);
        if k == "d" {
            // offer() waits until the visitor said no, or got the file.
            help_line("Answer y or n in the bottom line of your antwire.                    ");
            let ok = offer(`texts/${name}`);
            if ok {
                help_line(`${name} is in your downloads folder. Any key.                     `);
            } else {
                help_line("Not downloaded. Any key.                                          ");
            }
            key();
        } else if k == "q" || k == "esc" {
            return;
        }
    }
}
