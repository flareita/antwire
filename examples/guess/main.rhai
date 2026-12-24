// Guess the Number, the first room to read.
//
// A room is a folder with this script and the files it shows. Every
// visitor gets a fresh run of main(). Try it while you change it:
//
//    antwire check examples/guess    finds mistakes, with line and column
//    antwire room examples/guess     plays it in your terminal, F10 leaves
//
// Lines starting with // are comments. Rhai ignores them.

// Everything starts here.
fn main() {
    // cls() clears the screen. show() writes a file of the room folder:
    // title.ans holds the big colored title, made of ANSI codes.
    cls();
    show("title.ans");

    // user() tells who is visiting: name, fingerprint and country. The
    // name is name@digits, ada@3f9a1, so two visitors of one name differ.
    color("bright_white");
    print("  Hello " + user().name + "! I am thinking of a number from 1 to 100.\n\n");

    // A loop runs until a break. One round per turn.
    loop {
        play();
        color("cyan");
        print("\n  Play again? [y/n] ");
        // key() waits for one key and returns its name.
        if key() != "y" {
            break;
        }
        print("\n\n");
    }

    color("yellow");
    print("\n\n  Thanks for playing. Bye!\n");
    // bye() ends the visit.
    bye();
}

// One round: pick a secret number, then ask until the visitor finds it.
fn play() {
    // random(min, max) gives a whole number between min and max, both
    // included.
    let secret = random(1, 100);
    let tries = 0;

    loop {
        color("white");
        // input() shows a prompt and reads a line, here at most 3
        // characters. It always gives back text, even when digits are typed.
        let guess = to_number(input("  Your guess: ", 3));

        if guess < 1 || guess > 100 {
            color("bright_black");
            print("  A number from 1 to 100, please.\n");
            // continue skips the rest and asks again.
            continue;
        }

        tries += 1;
        if guess < secret {
            color("bright_blue");
            print(`  ${guess} is too low, go higher.` + "\n");
        } else if guess > secret {
            color("bright_red");
            print(`  ${guess} is too high, go lower.` + "\n");
        } else {
            color("bright_green");
            print(`  Right! It was ${secret}, found in ${tries} tries.` + "\n");
            record(tries);
            // return leaves the function and so ends the round.
            return;
        }
    }
}

// The best score of the room, kept in data/kv.ini with get() and set().
// Values are text: "" means nothing saved yet.
fn record(tries) {
    let best = get("best");
    if best == "" || tries < parse_int(best) {
        set("best", `${tries}`);
        set("best_by", user().name);
        color("bright_yellow");
        print("  That is a new record for this room!\n");
    } else {
        color("bright_black");
        print(`  The record is ${best} tries, by ${get("best_by")}.` + "\n");
    }
}

// Turns typed text into a number, or 0 when it is not one. parse_int()
// alone would stop the room with an error on text like "abc".
fn to_number(text) {
    if text == "" {
        return 0;
    }
    for c in text.chars() {
        if c < '0' || c > '9' {
            return 0;
        }
    }
    parse_int(text)
}
