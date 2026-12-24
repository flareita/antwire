// -------------------------------------------------------------------------
//  The welcome screen: the picture, the menu and the falling snow.
// -------------------------------------------------------------------------

fn welcome(sky, visit) {
    hide_cursor();
    cls();
    show("cabin.ans");

    // Line 24: who is calling. Line 25: the menu.
    let me = user();
    let op = sysop();
    let country = if me.country == "" { "--" } else { me.country };
    let state = if op.here { "at the keyboard" } else { "away" };

    at(1, 24);
    color("blue");
    print(" ░▒▓");
    color("bright_white", "blue");
    print(` ${me.name} `);
    color("blue");
    print("▓▒░ ");
    color("bright_black");
    print(`from ${country} · call #${visit} · sysop ${op.name} is ${state}`);

    at(1, 25);
    menu_item("M", "essages");
    menu_item("T", "extfiles");
    menu_item("C", "hat line");
    menu_item("P", "age sysop");
    menu_item("G", "oodbye");
    if is_sysop() {
        menu_item("A", `pprove ${waiting()}`);
    }

    // The snow. Each flake has a column (x) and a row (y), kept in two
    // lists: flake number i is at xs[i], ys[i].
    let xs = [];
    let ys = [];
    for i in 0..120 {
        xs.push(random(0, 79));
        ys.push(random(0, 17));
    }

    // Every 120 milliseconds move the snow, until the visitor presses a key.
    loop {
        // All the moves of one step go in one string, printed at once.
        let out = "\x1b[0m";
        for i in 0..xs.len() {
            let x = xs[i];
            let y = ys[i];

            // Erase the flake, but only in open sky, never over the drawing.
            if open_sky(sky, x, y) {
                out += move_to(x, y) + " ";
            }

            // One flake in three is near: it falls at every step.
            // The others fall one step in two. The wind blows right.
            let near = i % 3 == 0;
            if near || random(0, 1) == 0 {
                y += 1;
            }
            if random(0, 2) > 0 {
                x += 1;
            }
            if x >= 80 {
                x = 0;
            }

            // On the ground (row 18) a new flake starts at the top.
            if y >= 18 {
                x = random(0, 79);
                y = 0;
            }
            xs[i] = x;
            ys[i] = y;

            // Draw it. Flakes behind the logo, trees or cabin stay hidden.
            if open_sky(sky, x, y) {
                let flake = if near { "\x1b[97m*" } else { "\x1b[37m·" };
                out += move_to(x, y) + flake;
            }
        }
        print(out);

        let k = wait(120);
        if k != "" {
            return k;
        }
    }
}

// "[M]essages" with the letter in bright white.
fn menu_item(letter, rest) {
    color("blue");
    print("  [");
    color("bright_white");
    print(letter);
    color("blue");
    print("]");
    color("white");
    print(rest);
}

// Is the cell x, y open sky in sky.txt? Columns and rows count from 0.
fn open_sky(sky, x, y) {
    sky[y][x] == '.'
}

// The ANSI escape that moves the cursor. Same as at(x + 1, y + 1), but as
// text, so a whole step of snow can be printed with a single print().
fn move_to(x, y) {
    "\x1b[" + (y + 1) + ";" + (x + 1) + "H"
}

fn goodbye() {
    cls();
    color("blue");
    print("\n  ──══");
    color("bright_white");
    print(" Winter Wonderlands ");
    color("blue");
    print("══──\n\n");
    color("white");
    print(`  ${user().name}, thanks for calling. The fire stays lit.`);
    color("bright_black");
    print("\n\n  NO CARRIER\n");
    bye();
}
