// -------------------------------------------------------------------------
//  Moderation: the sysop reads the first message of every new author before
//  anybody else does. It is off. To turn it on:
//
//    1. write true instead of false in moderated(), here below
//    2. write your fingerprint in sysops.txt (antwire id shows it)
//
//  A new author leaves one message and it waits. The sysop enters the room
//  like everybody, from any computer, and finds [A]pprove in the menu. Once
//  approved an author writes freely. In a topic [X] hides all the messages
//  of an author, or shows them again.
//
//  A thousand new identities are no use to a spammer: nobody sees what they
//  write and only 20 messages can wait.
//
//  What it remembers, with set() and get():
//
//    author-<fingerprint>   "ok" approved, "no" hidden
//    authors                how many of them, the store has 1000 places
//    wait-1 ... wait-20     the messages that wait, "" for a free place:
//                           name fingerprint|topic id|title|text
//                           (no topic id: it starts a new topic)
// -------------------------------------------------------------------------

fn moderated() {
    false
}

// ---- Who is who

// Fingerprints are written in groups, "3f9a 07c2 ...": without the spaces
// they are easier to compare and to save.
fn my_id() {
    let id = user().fingerprint;
    id.replace(" ", "");
    id
}

// Is the visitor one of the fingerprints in sysops.txt?
fn is_sysop() {
    if !moderated() {
        return false;
    }
    for line in read("sysops.txt") {
        line.replace(" ", "");
        if line.to_lower() == my_id() {
            return true;
        }
    }
    false
}

// May the visitor write without asking?
fn may_write() {
    !moderated() || get("author-" + my_id()) == "ok" || is_sysop()
}

// ---- New authors

// Before the visitor types: a new author can leave one message, if there is
// a free place and the sysop did not say no before. Says why not.
fn can_send() {
    if may_write() {
        return true;
    }
    let why = "";
    if get("author-" + my_id()) == "no" {
        why = "The sysop does not take messages from you.";
    } else if place_of(my_id()) > 0 {
        why = "Your first message still waits for the sysop. One at a time.";
    } else if waiting() == 20 {
        why = "Too many new authors are waiting. Try again another day.";
    }
    at(3, 22);
    color("bright_yellow");
    if why == "" {
        print("The sysop reads your first message before it appears, only once.");
        return true;
    }
    print(why);
    help_line("any key to go back");
    key();
    false
}

// The longest message. What waits must fit in one value of set(), 1 KiB.
fn longest() {
    if may_write() { 400 } else { 160 }
}

fn leave_waiting(topic, title, text) {
    // "|" separates the fields: only the last one may contain it.
    title.replace("|", "/");
    for n in 1..=20 {
        if get(`wait-${n}`) == "" {
            set(`wait-${n}`, `${signature()}|${topic}|${title}|${text}`);
            break;
        }
    }
    at(3, 20);
    color("bright_green");
    print("Thank you. Your message appears when the sysop approves you.");
    help_line("any key to go back                                              ");
    key();
}

// How many messages wait.
fn waiting() {
    let count = 0;
    for n in 1..=20 {
        if get(`wait-${n}`) != "" {
            count += 1;
        }
    }
    count
}

// The place where the message of this author waits, 0 if there is none.
fn place_of(id) {
    for n in 1..=20 {
        // Only the signature counts, the text may say anything.
        if get(`wait-${n}`).split("|", 2)[0].ends_with(" " + id) {
            return n;
        }
    }
    0
}

// ---- The sysop

// Shows the messages that wait, one by one.
fn approve() {
    for n in 1..=20 {
        let message = get(`wait-${n}`);
        if message == "" {
            continue;
        }
        let m = message.split("|", 4);
        let author = m[0];
        let id = author.split(" ")[1];

        cls();
        title_bar("New authors");
        at(3, 4);
        color("bright_yellow");
        print(name_in(author));
        at(3, 5);
        color("bright_black");
        print(if m[1] == "" { "new topic: " } else { "reply to: " } + m[2]);
        color("white");
        let row = 7;
        for l in wrap(m[3], 74) {
            at(3, row);
            print(l);
            row += 1;
        }
        help_line("[A] approve the author   [R] refuse   [N] next   [Q] back");

        let k = key().to_lower();
        if k == "q" || k == "esc" {
            return;
        } else if k == "a" && decide(id, "ok") {
            if m[1] == "" {
                add_topic(author, m[2], m[3]);
            } else {
                add_post(m[1], author, m[3]);
            }
            set(`wait-${n}`, "");
        } else if k == "r" {
            decide(id, "no");
            set(`wait-${n}`, "");
        }
    }
}

// Remembers "ok" or "no" for an author. False when there is no place left.
fn decide(id, verdict) {
    if get("author-" + id) == "" {
        let count = if get("authors") == "" { 0 } else { parse_int(get("authors")) };
        if count >= 800 {
            return false;
        }
        set("authors", `${count + 1}`);
    }
    set("author-" + id, verdict);
    true
}

// Hides the author of a post of this topic, or shows them again.
fn hide_author(topic) {
    cls();
    title_bar("Hide or show an author");
    at(3, 4);
    let name = ask("Name with its digits, as in the topic: ", 30);
    for post in lines(`p-${topic}.txt`, 1000) {
        let author = post.split("|", 3)[1].split(" ");
        if author.len() > 1 && author[0] == name {
            let hidden = get("author-" + author[1]) == "no";
            decide(author[1], if hidden { "ok" } else { "no" });
            at(3, 6);
            print(if hidden { "Shown again." } else { "Hidden, here and in every topic." });
            help_line("any key to go back");
            key();
            return;
        }
    }
}

// The records, newest first, without those of hidden authors and without
// broken lines. `field` says where the author is: 2 in a topic, 1 in a post.
// What its author deleted stays out too. With `keep` it stays in its place,
// without the text, that is for posts only.
// A list holds at most 64 KiB of text, so very old records stay out.
fn newest(records, field, keep) {
    // set() keeps its values in kv.ini, one per line: "author-3f9a... = no".
    // Reading it once is faster than a get() for each record.
    let hidden = #{};
    if moderated() {
        for l in lines("kv.ini", 1000) {
            if l.starts_with("author-") && l.ends_with(" = no") {
                hidden[l.sub_string(7, l.len() - 12)] = true;
            }
        }
    }
    let deleted = #{};
    let shown = [];
    let size = 0;
    for i in 1..=records.len() {
        let r = records[records.len() - i];
        size += r.bytes;
        if size > 40000 {
            break;
        }
        let f = r.split("|", field + 2);
        if f.len() == field + 2 {
            let author = f[field].split(" ");
            if author.len() < 2 {
                shown.push(r);
            } else if f[0] == "deleted" {
                // Good only for a record of the same fingerprint.
                let name = f[field + 1];
                if field == 1 {
                    name = name.sub_string(name.index_of(" ") + 1); // after the time
                }
                deleted[author[1] + " " + name] = true;
            } else if author[1] in hidden {
                continue;
            } else {
                let name = if field == 1 { post_key(f[0], f[2]) } else { f[0] };
                if !(author[1] + " " + name in deleted) {
                    shown.push(r);
                } else if keep {
                    shown.push(`${f[0]}|${f[1]}|`);
                }
            }
        }
    }
    shown
}
