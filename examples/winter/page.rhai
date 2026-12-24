// -------------------------------------------------------------------------
//  Page the sysop: one line, nothing more. page(text) returns true when
//  the sysop is at the antwire interface and got it: the sysop may then
//  invite the visitor to a chat, and the visitor's antwire asks in its
//  bottom line. Otherwise, or over the page limits, the line is kept in
//  data/sysop-mail.txt for later.
// -------------------------------------------------------------------------

fn page_sysop() {
    let op = sysop();
    hide_cursor();
    cls();
    title_bar("Page the sysop");
    at(3, 4);
    color("white");
    let state = if op.here { "is at the keyboard" } else { "is away from the keyboard" };
    print(`${op.name} ${state}.`);
    at(3, 6);
    print("Write one line. The sysop may invite you to chat.");
    at(3, 8);
    let text = ask("Page (empty to cancel): ", 200);
    if text == "" {
        return;
    }
    at(3, 10);
    if page(text) {
        color("bright_green");
        print("The sysop got your page. If they invite you, your antwire");
        at(3, 11);
        print("asks in its bottom line whether to open the chat.");
    } else {
        let me = user();
        append("sysop-mail.txt", `${now()}|${me.name}|${me.fingerprint}|${text}`);
        color("bright_green");
        print("The sysop cannot answer now: your line waits in the mailbox.");
    }
    help_line("any key to go back");
    key();
}
