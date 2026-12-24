// -------------------------------------------------------------------------
//  The message base.
//
//  Everything lives in plain text files in data/, one record per line,
//  fields separated by "|":
//
//    data/topics.txt     id|time|author|title
//    data/p-<id>.txt     time|author|text      (the posts of one topic)
//
//  The author is a name and a fingerprint, "ada@3f9a1 3f9a07c2...": names
//  change, the fingerprint does not. Posts of older versions of this room
//  have the name alone.
//
//  Nothing is ever taken out of these files. To delete is to add a line,
//  with the author who deletes in the usual place:
//
//    data/topics.txt     deleted|time|author|id of the topic
//    data/p-<id>.txt     deleted|author|time, time of the post, its start
//                        (separated by spaces)
//
//  newest() leaves out what such a line names. The line always comes after
//  the record it is about, so whoever reads the end of a file finds both.
//
//  The title and the text come last so they may contain "|" themselves:
//  split("|", 4) cuts the line in at most 4 pieces.
// -------------------------------------------------------------------------

fn message_base() {
    let page = 0;
    loop {
        // Newest topics first, nine on a page so a single key picks one.
        let topics = newest(lines("topics.txt", 1000), 2, false);
        let pages = if topics.len() == 0 { 1 } else { (topics.len() + 8) / 9 };
        if page >= pages {
            page = pages - 1;
        }
        // The topics of this page.
        let shown = topics.extract(page * 9, 9);

        hide_cursor();
        cls();
        title_bar("Message base");
        if shown.len() == 0 {
            at(3, 4);
            color("bright_black");
            print("No topics yet. Press N to start the first one.");
        }
        for r in 0..shown.len() {
            draw_topic(r, shown[r].split("|", 4));
        }
        help_line(`[1-9] read   [N] new topic   [←→] page ${page + 1}/${pages}   [Q] back`);

        let k = key().to_lower();
        let n = digit(k, shown.len());
        if n >= 0 {
            let t = shown[n].split("|", 4);
            read_topic(t[0], t[3]);
        } else if k == "n" {
            new_topic();
        } else if k == "right" && page + 1 < pages {
            page += 1;
        } else if k == "left" && page > 0 {
            page -= 1;
        } else if k == "q" || k == "esc" {
            return;
        }
    }
}

// Row r of the list. t is a topic already split: [id, time, author, title].
fn draw_topic(r, t) {
    let posts = newest(lines(`p-${t[0]}.txt`, 1000), 1, false).len();
    at(3, r * 2 + 4);
    color("bright_yellow");
    print(`${r + 1}  `);
    color("bright_white");
    print(t[3]);
    at(52, r * 2 + 4);
    color("white");
    print(name_in(t[2]));
    at(6, r * 2 + 5);
    color("bright_black");
    print(`${posts} posts · started ${stamp(parse_int(t[1]))} UTC`);
}

fn new_topic() {
    cls();
    title_bar("New topic");
    if !can_send() {
        return;
    }
    at(3, 4);
    color("white");
    print("A short title and a first message. An empty title cancels.");
    at(3, 6);
    let title = ask("Title: ", 60);
    if title == "" {
        return;
    }
    at(3, 8);
    let text = ask("Message: ", longest());
    if text == "" {
        return;
    }
    if may_write() {
        let id = add_topic(signature(), title, text);
        read_topic(id, title);
    } else {
        leave_waiting("", title, text);
    }
}

fn read_topic(id, title) {
    let at_end = false;
    loop {
        let topic = topic_line(id);
        if topic == "" {
            return; // deleted in the meantime
        }
        // Build the lines for the pager: a header per post, then its text.
        let body = [];
        let posts = newest(lines(`p-${id}.txt`, 1000), 1, true);
        posts.reverse(); // the oldest on top
        let mine = is_mine(topic, 2);
        for post in posts {
            let p = post.split("|", 3);
            if p[2] == "" {
                body.push("D  message deleted by its author");
                body.push("T");
                continue;
            }
            if is_mine(post, 1) {
                mine = true;
            }
            body.push(`H${name_in(p[1])} · ${stamp(parse_int(p[0]))} UTC`);
            for l in wrap(p[2], 74) {
                body.push("T  " + l);
            }
            body.push("T");
        }

        let help = "[R] reply";
        if mine {
            help += "   [D] delete";
        }
        if is_sysop() {
            help += "   [X] hide";
        }
        let k = pager(title, body, help, at_end);
        if k == "r" {
            reply(id, title);
            at_end = true; // show the new post
        } else if k == "d" && mine {
            if delete_mine(id, title) {
                return; // the topic is gone
            }
        } else if k == "x" && is_sysop() {
            hide_author(id);
        } else if k == "q" || k == "esc" {
            return;
        }
    }
}

fn reply(id, title) {
    cls();
    title_bar("Reply to: " + title);
    if !can_send() {
        return;
    }
    at(3, 4);
    let text = ask("Message (empty to cancel): ", longest());
    if text == "" {
        return;
    }
    if topic_line(id) == "" {
        at(3, 20);
        color("bright_yellow");
        print("Too late, the author deleted this topic.");
        help_line("any key to go back");
        key();
    } else if may_write() {
        add_post(id, signature(), text);
    } else {
        leave_waiting(id, title, text);
    }
}

// ---- Deleting. Everybody can delete what they wrote, who starts a topic
//      can delete all of it.

// Shows what the visitor wrote in a topic, to pick what to delete. True
// when the topic is gone.
fn delete_mine(id, title) {
    let page = 0;
    loop {
        let topic = topic_line(id);
        if topic == "" {
            return true;
        }
        let owner = is_mine(topic, 2);
        let posts = newest(lines(`p-${id}.txt`, 1000), 1, false);
        let mine = [];
        for post in posts {
            if is_mine(post, 1) {
                mine.push(post);
            }
        }
        if mine.len() == 0 && !owner {
            return false;
        }
        // Nine on a page so a single key picks one.
        let pages = if mine.len() == 0 { 1 } else { (mine.len() + 8) / 9 };
        if page >= pages {
            page = pages - 1;
        }
        let shown = mine.extract(page * 9, 9);

        hide_cursor();
        cls();
        title_bar("Delete what you wrote");
        at(3, 3);
        color("white");
        print("Delete what? Topic: " + title.sub_string(0, 55));
        for r in 0..shown.len() {
            let p = shown[r].split("|", 3);
            at(3, r * 2 + 5);
            color("bright_yellow");
            print(`${r + 1}  `);
            color("bright_black");
            print(stamp(parse_int(p[0])) + "  ");
            color("bright_white");
            print(p[2].sub_string(0, 50));
        }
        let all = if owner { "[T] the whole topic   " } else { "" };
        help_line(`[1-9] message   ${all}[←→] page ${page + 1}/${pages}   [Q] back`);

        let k = key().to_lower();
        let n = digit(k, shown.len());
        if n >= 0 {
            if sure("Delete this message?") {
                let p = shown[n].split("|", 3);
                append(`p-${id}.txt`, `deleted|${signature()}|${now()} ${post_key(p[0], p[2])}`);
                // A topic of yours without messages has no reason to stay.
                if owner && posts.len() == 1 {
                    delete_topic(id);
                    return true;
                }
            }
        } else if k == "t" && owner {
            let others = posts.len() - mine.len();
            let what = if others == 0 {
                "Delete the whole topic?"
            } else {
                `Delete the whole topic, with ${others} message${if others == 1 { "" } else { "s" }} by others?`
            };
            if sure(what) {
                delete_topic(id);
                return true;
            }
        } else if k == "right" && page + 1 < pages {
            page += 1;
        } else if k == "left" && page > 0 {
            page -= 1;
        } else if k == "q" || k == "esc" {
            return false;
        }
    }
}

// What names a post among those of its author: a fast writer can send two
// in the same second, so the time alone is not enough.
fn post_key(time, text) {
    time + " " + text.sub_string(0, 40)
}

fn delete_topic(id) {
    append("topics.txt", `deleted|${now()}|${signature()}|${id}`);
}

// Asks before deleting. Only Y is a yes.
fn sure(question) {
    at(3, 23);
    color("bright_red");
    print(question + " [Y/N]");
    key().to_lower() == "y"
}

// Did the visitor write this record? `field` says where its author is, 2 in
// a topic and 1 in a post. Only the fingerprint counts, names can be the
// same. Very old records have no fingerprint and belong to nobody.
fn is_mine(record, field) {
    let f = record.split("|", field + 2);
    f.len() == field + 2 && f[field].ends_with(" " + my_id())
}

// The record of a topic, "" when it was deleted.
fn topic_line(id) {
    let found = "";
    for t in lines("topics.txt", 1000) {
        if t.starts_with(id + "|") {
            found = t;
        } else if t.starts_with("deleted|") && t.ends_with("|" + id) {
            return "";
        }
    }
    found
}

// Writes a post at the end of a topic.
fn add_post(id, author, text) {
    append(`p-${id}.txt`, `${now()}|${author}|${text}`);
}

// Writes a new topic with its first post and returns its id.
fn add_topic(author, title, text) {
    // The time is a good id: two topics in the same second are unlikely,
    // the number of topics added at the end makes it even rarer.
    let id = `${now()}${lines("topics.txt", 1000).len() % 100}`;
    add_post(id, author, text);
    append("topics.txt", `${id}|${now()}|${author}|${title}`);
    id
}

// Who signs a new post: the name of today and the fingerprint.
fn signature() {
    `${user().name} ${my_id()}`
}

// The name in a signature: "ada@3f9a1 3f9a07c2..." gives "ada@3f9a1".
fn name_in(author) {
    author.split(" ")[0]
}
