// The room used by the tests: menus, a guestbook and a download.

fn main() {
    let v = get("visits");
    let visits = if v == "" { 1 } else { parse_int(v) + 1 };
    set("visits", `${visits}`);
    loop {
        cls();
        show("welcome.ans");
        color("bright_white");
        print("\n  Hello " + user().name + "!");
        color("bright_black");
        print(`  visit number ${visits}` + "\n\n");
        color("cyan");
        print("  [1] news   [2] guestbook   [3] files   [q] quit\n");
        switch key() {
            "1" => news(),
            "2" => guestbook(),
            "3" => downloads(),
            "q" => {
                color("yellow");
                print("\n  See you soon.\n");
                bye();
            }
        }
    }
}

fn news() {
    cls();
    show("news.txt");
    color("bright_black");
    print("\n  any key to go back");
    key();
}

fn guestbook() {
    cls();
    color("bright_yellow");
    print("Guestbook\n\n");
    color("white");
    for l in lines("guestbook.txt", 15) {
        print("  " + l + "\n");
    }
    color("green");
    let msg = input("\n  your message (empty to skip): ", 120);
    if msg != "" {
        append("guestbook.txt", user().name + ": " + msg);
    }
}

fn downloads() {
    cls();
    color("bright_yellow");
    print("Files\n\n");
    let list = files("pub");
    color("white");
    for i in 0..list.len() {
        print(`  [${i + 1}] ${list[i]}` + "\n");
    }
    color("bright_black");
    print("\n  number to download, any other key to go back");
    let i = "123456789".index_of(key());
    if i >= 0 && i < list.len() {
        color("green");
        if offer(`pub/${list[i]}`) {
            print("\n  done, check your downloads folder");
        } else {
            print("\n  not downloaded");
        }
        key();
    }
}
