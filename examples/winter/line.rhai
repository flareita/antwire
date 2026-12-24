// -------------------------------------------------------------------------
//  The chat line, like the X.25 chats of the early nineties (QSD and its
//  friends) as their users remember them:
//
//    * There is no public room, only the numbered list of who is in.
//    * "3 hello" sends hello to number 3 only. "3" alone picks number 3:
//      from then on every line goes to them.
//    * Messages wait in one big queue. It is shown when you are not
//      typing, then the list comes back.
//    * "/banner text" reaches everybody, like the wall message before a
//      shutdown.
//    * 14 lines. The 15th caller finds the line busy.
//
//  Every message is one line in a text file:
//
//    data/line.log     time|from|to|text   (to * for a banner)
//    data/line.log.1   the older lines, once line.log was full
//
//  since() hands us only the lines written after our last look: that file
//  is the queue. Open it with an editor and you read the whole chat, the
//  sysop can too, as on the old systems.
// -------------------------------------------------------------------------

fn chat_line() {
    show_cursor();
    cls();
    color("white");
    // With the moderation on, only the authors the sysop approved.
    if !may_write() {
        print("PAD> CALL WWLINE\nCLR NA\n\nAPPROVED CALLERS ONLY. LEAVE A MESSAGE IN THE MESSAGE BASE FIRST.\n");
        key();
        return;
    }
    let me = user().name;
    let number = join("line", 14);
    if number == 0 {
        print("PAD> CALL WWLINE\nCLR OCC\n\nLINE BUSY, ALL 14 LINES IN USE. CALL AGAIN LATER.\n");
        key();
        return;
    }
    show("line-banner.txt");
    print("\n" + `  YOU ARE NUMBER ${number}. /h FOR HELP.` + "\n");
    list_users(me);

    // Where we are in the log: only what is written from now on.
    let log = "line.log";
    let pos = since(log, -1).next;
    let partner = "";
    prompt(partner);

    loop {
        // Not typing: every 2.5 seconds look at the queue.
        let k = wait(2500);
        if k == "" {
            let got = since(log, pos);
            pos = got.next;
            let mine = for_me(got.lines, me);
            if mine.len() > 0 {
                print("\r\x1b[K");      // erase the prompt line
                deliver(mine);
                list_users(me);
                prompt(partner);
            }
            continue;
        }

        // A key: the visitor started typing. Read the rest of the line.
        let line = read_line(k);
        if line == "\x1b" {
            print("\n");
            prompt(partner);
            continue;
        }
        line.trim();
        let words = line.split(" ", 2);
        let first = words[0];
        let rest = if words.len() > 1 { words[1] } else { "" };

        if line == "" {
            // An empty line: show the queue now, then the list.
            let got = since(log, pos);
            pos = got.next;
            deliver(for_me(got.lines, me));
            list_users(me);
        } else if first == "/q" || first == "/quit" {
            leave("line");
            print("\nCLR CONF\n");
            return;
        } else if first == "/h" || first == "/help" {
            print("\n  3 hello       send hello to number 3 only");
            print("\n  3             talk to number 3 from now on");
            print("\n  /l            the list of who is in");
            print("\n  /banner text  a message for everybody");
            print("\n  /q            hang up");
            print("\n  Empty line    show the queue now");
            print("\n  The sysop keeps the log of the line.\n");
        } else if first == "/l" || first == "/list" {
            list_users(me);
        } else if first == "/banner" {
            if rest != "" {
                append(log, `${now()}|${me}|*|${rest}`);
                print("\n  SENT TO ALL\n");
            }
        } else if is_number(first) {
            let to = name_of(parse_int(first));
            if to == "" {
                print("\n" + `  NUMBER ${first} IS NOT CONNECTED` + "\n");
            } else if rest == "" {
                partner = to;
                print("\n" + `  TALKING TO ${to}` + "\n");
            } else {
                append(log, `${now()}|${me}|${to}|${rest}`);
            }
        } else if partner == "" {
            print("\n  PICK A NUMBER FIRST: 3 hello, or /h FOR HELP\n");
        } else if number_of(partner) == 0 {
            print("\n" + `  ${partner} HAS LEFT THE LINE` + "\n");
            partner = "";
        } else {
            append(log, `${now()}|${me}|${partner}|${line}`);
        }
        prompt(partner);
    }
}

fn prompt(partner) {
    print("\n");
    color("bright_white");
    print(if partner == "" { "> " } else { `${partner}> ` });
    color("white");
}

// Reads a line typed by the visitor, starting from the key already
// pressed. Enter ends it, Backspace erases, Esc gives up and returns
// "\x1b". (input() would not do: it cannot start from a key we have.)
fn read_line(first) {
    let text = "";
    let k = first;
    loop {
        if k == "enter" {
            return text;
        } else if k == "esc" {
            return "\x1b";
        } else if k == "backspace" {
            if text.len() > 0 {
                text = text.sub_string(0, text.len() - 1);
                print("\x08 \x08");
            }
        } else if k.len() == 1 && text.len() < 200 {
            text += k;
            print(k);
        }
        k = key();
    }
}

// The messages of the queue that are for us, each as a list of its fields:
// time, from, to, text.
fn for_me(lines, me) {
    let mine = [];
    for l in lines {
        let f = l.split("|", 4);
        if f.len() == 4 && f[1] != me && (f[2] == me || f[2] == "*") {
            mine.push(f);
        }
    }
    mine
}

// Prints them.
fn deliver(mine) {
    for f in mine {
        if f[2] == "*" {
            color("bright_white");
            print("\n" + `*** BANNER FROM ${f[1]}: ${f[3]} ***`);
            color("white");
        } else {
            let n = number_of(f[1]);
            print("\n" + `(${if n == 0 { "--" } else { two(n) }}) ${f[1]}: ${f[3]}`);
        }
    }
    print("\n");
}

// The numbered list, as it came back after each queue.
fn list_users(me) {
    print("\n  NUM  NICK                    FROM\n");
    for s in who("line") {
        let mark = if s.name == me { "*" } else { " " };
        let nick = s.name;
        nick.pad(22, ' ');
        let from = if s.country == "" { "--" } else { s.country };
        print(`  ${two(s.number)}${mark}  ${nick}  ${from}` + "\n");
    }
}

// The name of the caller with this number, "" if nobody has it.
fn name_of(number) {
    for s in who("line") {
        if s.number == number {
            return s.name;
        }
    }
    ""
}

// The number of a caller by name, 0 if they hung up.
fn number_of(name) {
    for s in who("line") {
        if s.name == name {
            return s.number;
        }
    }
    0
}

// True for "3" or "12": only digits.
fn is_number(word) {
    if word == "" {
        return false;
    }
    for c in word.chars() {
        if !"0123456789".contains(c) {
            return false;
        }
    }
    true
}
