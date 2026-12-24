<p align="center">
  <img src="assets/logo.svg" width="112" height="112" alt="The logo of antwire">
</p>

# antwire

`antwire` is a small encrypted network that lives in your terminal. Every
node can chat with other nodes, send them files and host a BBS room with
ANSI art. Nodes find each other without any central server, like ants
leaving trails for the rest of the colony. You see names and countries,
not IP addresses. Nodes behind NAT can still be reached. Everything is
post-quantum, the key exchange and the signatures alike. It runs on Linux,
macOS and Windows.

This is a beta. Expect defects. Nobody outside the project has reviewed the
cryptography yet. Do not use it for anything sensitive.

The protocol is described in [SPEC.md](SPEC.md).

## Everyday use

Paste one line to install antwire or to update it. On Linux and macOS in a
terminal:

```console
curl -fsSL https://antwire.flare.it/install.sh | sh
```

On Windows in PowerShell, from the Start menu:

```powershell
irm https://antwire.flare.it/install.ps1 | iex
```

Then on every system:

```console
antwire nick ada
antwire
```

The first line chooses your name, the second opens the interface. Others
see you as `ada@3f9a1`, the name and the first five digits of your
fingerprint. The home tab lists the ants around you:

* Enter on an ant with a BBS room opens the room. Ctrl+C opens a chat with
  it, there and inside the room. On an ant without a room Enter opens the
  chat.
* Every chat or room gets its own tab. F1 is home, F2 to F9 are the tabs,
  F12 closes one and Ctrl+Q quits.
* In a chat, drop a file on the window to send it. The other side types
  `/accept`.
* When someone wants to chat with you, the bottom line asks first. Press y
  and a new tab opens, n declines. Nothing connects before your yes. A room
  visit needs no answer.
* A call rings like a telephone. The terminal bell strikes twice every
  four seconds and the window title says who is calling, for up to a
  minute. A visitor paging you from your room rings the same way. Your
  terminal decides what the bell does: a sound, a flash, a mark on the tab
  or nothing at all.
* While your call rings, Esc on home gives up. Whoever you call can say no
  or not answer, you only learn that they are not available.
* Either side can close a chat at any moment with F12.

Chats and files live only in the interface, where you see who asks and
answer. Without it you can still look around and visit rooms:

```console
antwire id            # your name and fingerprint
antwire ants          # who is around
antwire bbs flare@fb664   # visit flare's room (F10 leaves)
antwire bbs fb66 4d04 bff8 e2f8 e33f d1c8 8053 d8b1   # the same by fingerprint
```

A name belongs to nobody. Two ants may both be called ada and both work,
the digits after `@` tell them apart. They are the start of the
fingerprint and the fingerprint is what counts. It names one key and
nobody else holds it. Ask a friend for theirs (`antwire id` or the top line
of home in the interface) and you call exactly them. No IP address is
needed. A bare name works too while only one ant has it.

Your digits come with your key and stay as long as you keep it. A new key
means new digits. Take your key with you with `antwire export` (see
Moving an identity).

`antwire nick` changes the name whenever you like, `/nick` does the same in
the interface. Names are lower case: `Ada` is `ada`.

That is all most people need. The rest of this page covers the details.

## Why it is like this

antwire has some friction on purpose. It lives in a terminal, it has keys to
learn and it asks you to compare fingerprints. The learning curve is
slightly steep and that is part of the design. It rewards people who take
the time to understand it.

This is also why the source is available but not open. You can read it,
check it and build it. A changed version that smooths the friction away
would be a different program.

The protocol is free. [pheromone](https://github.com/flareita/pheromone) is
under Apache-2.0 and anybody can build their own program on it, a commercial
one too.

## More about installing

Both lines download the archive for your computer, check its SHA-256 and
leave your identity and settings alone. You can read the scripts first, at
<https://antwire.flare.it/install.sh> and
<https://antwire.flare.it/install.ps1>. The checksum finds a damaged
download. It comes from the same site as the archive so it does not protect
from a site taken over by somebody else.

### Linux and macOS

antwire goes to `~/.local/bin` or to `/usr/local/bin` when run as root.
The script offers to add that folder to your PATH (in `~/.zshrc` on macOS)
and says how to start antwire. There is no archive for Intel Macs.

To install by hand unpack the archive and run `./install.sh`. On macOS you
can also double-click `install.command` in the Finder. If macOS says it
cannot check the developer, right-click it and choose Open.

### Windows

The script puts `antwire.exe` in `%LOCALAPPDATA%\Programs\antwire` and adds
that folder to your PATH. It needs no administrator rights.

You can also use the zip and put `antwire.exe` anywhere in your PATH. The
browser marks what it downloads and antwire is not signed. That is why
Windows may answer "Windows protected your PC". Before you unpack the zip
check it against `SHA256SUMS`, then open its Properties, tick Unblock and
press OK.

* The Windows firewall may ask once whether antwire can accept connections.
  Without it antwire still works but fewer nodes can call you directly.
* Smart App Control, active on some Windows 11 computers, can block
  programs that are not signed. The installer cannot change that.
* To uninstall delete `%LOCALAPPDATA%\Programs\antwire` and remove it from
  your PATH. Your identity and settings stay in `%APPDATA%\antwire`.

## Configuration

The file `antwire.ini` is created on first start in the configuration folder
of your system:

* Linux: `~/.config/antwire`
* macOS: `~/Library/Application Support/antwire`
* Windows: `%APPDATA%\antwire`

```ini
[node]
name = ada
port = 11011
country = IT
geolocate = yes
listed = yes
upnp = yes
lan = no
downloads = ~/Downloads

[crypto]
ciphers = aes256-gcm, twofish-gcm, serpent-gcm

[seeds]
1 = www.flare.it:11011

[bbs]
enabled = no
path = ./room
kind = bbs
```

* `port` is 11011 by default and needs no special rights. Open it in the
  firewall of a server. On a home router forward it if you can.
* `mode = direct` is for a server with a public address. It serves as a
  router at once and needs no other node to test its port. The default,
  `mode = auto`, tests it. `mode = nat` never serves as a router.
* With `upnp = yes` antwire asks your home router to forward the port with
  PCP, NAT-PMP or UPnP and removes the forward when it quits.
* `name` is one word, `a-z`, `0-9` and `-`, 3 to 16 characters. It is
  `ant` until you choose one with `antwire nick`. Write it without the
  `@` and the digits, antwire adds them.
* With `geolocate = yes` your country comes from ifconfig.co (it sees your IP,
  a VPN changes the answer). If that fails or `geolocate = no` is set,
  antwire uses `country`, an ISO code such as `IT` or `US`. Leave it empty
  to publish no country.
* antwire tests whether others can reach you. A node they can reach becomes
  a router for the others and its IP address is public in its record.
  Behind NAT, even the carrier grade NAT of many mobile and metropolitan
  networks, a node is a user. It keeps links to a few routers and its
  address stays hidden. Only someone you accepted learns it, because the
  session then goes straight between the two nodes.
* With `listed = no` you can connect and help the network without announcing
  yourself.
* `ciphers` lists the ones you accept, preferred first.
* `[seeds]` lists public nodes, one per line. A new node asks them for the
  colony the first time. After that it remembers the public nodes it reached
  for 30 days and tries them first. The seeds matter only when none of
  those answers. Add a second seed if you know another public node.
* `kind` says what your room is. Every room is a program written in Rhai,
  but BBSes have a long history and get a category of their own:
  * `kind = bbs` is a bulletin board system in the classic sense, with
    message areas, files, often a chat, a page for the sysop and a few
    games (doors). Winter Wonderlands is one. Others see it as `BBS`.
  * `kind = room` is any other program: a game, a recipe book, a few pages
    of text. Guess the Number is one. Others see it as `ROOM`.
* `title` names your room in 32 characters at most, for example
  `title = Winter Wonderlands`. It travels only inside a visit. Others see
  it in their lists after they entered your room, never before.
* With `lan = yes` antwire talks only to the local network and never to the
  internet. See the next section.

## In a classroom

With `lan = yes` a class has its own colony, closed to the internet. It is
the same program with the same commands, made to teach programming. Each
child writes a room in Rhai, the others visit it at once.

Every computer of the class sets these lines in `antwire.ini`, with the
address of the teacher's computer as the seed:

```ini
[node]
name = giulia
lan = yes

[seeds]
1 = 192.168.1.10:11011

[bbs]
enabled = yes
path = ./room
kind = room
```

The teacher's computer runs `antwire` like the others. It becomes the router
of the class because the others reach it on the local network.

A teacher who wants no chats among the children gives them a script that
starts the room server instead of the interface. `antwire serve` takes no
chats, it only hosts the room:

```sh
#!/bin/sh
# room.sh: share my room with the class
exec antwire serve
```

On Windows the same goes in `room.bat` as `antwire serve`. antwire itself
needs no administrator rights. The Windows firewall asks once whether
antwire may receive connections. Allowing it can take an administrator
password. Allow it for private networks only. A computer that refuses works
as a user behind NAT, through the teacher's computer.

## Security

* The key exchange is hybrid X25519 + ML-KEM-768 (post-quantum).
* Node identities are hybrid Ed25519 + ML-DSA-65 keys (post-quantum), checked
  on first contact like SSH. A signature is valid only when both halves are.
* Every key carries a proof of work, a few seconds of CPU when it is made.
  A key whose fingerprint starts with chosen digits costs about a million
  of them. Nobody can cheaply pose as `ada@3f9a1`. A key you never
  met with the name and digits of one you know is stopped with a warning.
* Data is encrypted with AES-256, Twofish or Serpent in GCM mode, chosen by the two nodes
  from their lists.
* Nodes behind NAT are reached without a relay. Routers only pass short
  call messages, the session goes straight between the two nodes. When two
  nodes behind strict NATs cannot reach each other the chat does not open,
  nothing carries it for them.
* Every refusal looks the same and comes after a random delay. A caller
  cannot tell a no from an absence.
* A visit to a room shows the two IP addresses to each other, as visiting a
  web site does.
* Remote rooms never write to your terminal directly. Their output is drawn
  on a virtual screen first so a room cannot change your window title or
  clipboard.
* Rooms run in a Rhai sandbox with limits on CPU, memory and disk. They
  cannot reach files outside their folder, the network or other programs.

## The interface

The status line at the bottom starts with a light, as in the old
peer-to-peer networks. Green means others reach you at your own address,
yellow through your routers, grey not yet. Calls work with green and with
yellow.

| Key | Action |
| --- | --- |
| F1 | home |
| F2 to F9 | tabs, in the order they were opened |
| Ctrl+N, Ctrl+P | next and previous tab |
| F12 or Ctrl+W | close the tab and its session |
| Ctrl+Q | quit |
| Ctrl+A | about antwire, Esc closes it |
| Enter on home | the room of the selected ant. The chat when it has no room |
| Ctrl+C on home or in a room | chat with that ant |
| Ctrl+B on home | visit the room of the selected ant |
| Space on home | make the selected ant a favorite, or stop |
| PageUp, PageDown | scroll a chat |

Commands work in any chat tab and on home: `/chat <name@digits>`,
`/bbs <name@digits>` (both also take a bare name or a fingerprint, with or
without its spaces), `/connect <host:port>`, `/nick <name>`, `/help` (or
`/?`) and `/quit` (or `/exit`). Typing `@` after a name adds its digits
when one ant has that name. When more have it, the bottom line lists them.
The name changes at most once a minute. A chat tab also has `/send`, `/accept`,
`/reject`, `/cancel` and `/close`.

A favorite has a blue `*` next to its name and stays at the top of the list.
Press Space on an ant to add the star and Space again to remove it.

`/block <name@digits>` refuses every call and visit of an ant. In a chat tab
`/block` alone means the ant you are talking to. Its chats close, it leaves
your room and it goes to the bottom of the list, marked `blocked`. Nobody
tells it, it only finds you not available. `/unblock <name@digits>` lets it
back and `/unblock` alone lists the blocked ants.

A block follows the key, a new name does not get around it. A new key would
because anybody can make one in a few seconds. For this reason after a
`/block` the ants you had never seen before wait 30 minutes. Until then they
cannot call you or enter your room and find you not available. Ants already
in your list, past visitors of your room, people you chatted with and your
favorites get in as always.
Another `/block` starts the 30 minutes again. The wait ends early when you
unblock everybody or restart antwire. The block itself stays.

On a server `antwire serve` has no interface, use the command line on the
same machine. There is no need to stop it:

```console
antwire visitors              # who entered the room lately
antwire block pest@3f9a1      # out of the room and refused from now on
antwire unblock pest@3f9a1    # let back in
```

The running server notices in a couple of seconds and the 30 minutes start
there too. Each node has its own list, a block at home does not cover your
server. When the server has its own configuration, name it with `-c` as you
do for `serve`. With the service made by `vps-install.sh`:

```console
sudo -u antwire antwire -c /var/lib/antwire/antwire.ini block pest@3f9a1
```

A block does not delete what somebody already wrote in the room. That is in
the files of its `data` folder.

The tab bar marks new messages with `●`, a waiting file offer with `!` and
a closed session with `✕` and a chat still ringing with `…`. Questions such
as accepting a chat, trusting a new contact or downloading a file from a
room appear in the bottom line and take y or n.

Next to the name the home list shows `BBS` for an ant hosting a bulletin
board system, `ROOM` for one hosting any other program and nothing for the
others. A room you visited also shows its title. Nobody can put words in
your list before you chose to enter their room. It shows `chat` for an ant with somebody at the interface. An ant started with `antwire serve` hosts its
room but takes no chats. Ctrl+C on it says so at once. Ants that quit or
were not heard from for 20 minutes stay at the bottom of the list, marked
`offline`. A chat stays open as long as both sides are there. One that
hears nothing from the other side for 90 seconds closes and tells why.

While the interface runs, your node also answers calls and hosts your room
if it is enabled, like `antwire serve`.

## File transfers

Transfers work like ZMODEM did on the old BBSes, with a progress line and
resume:

```console
Sending: photo.jpg  [#############.......]  67%  Bytes Sent: 1376256/2048000  BPS: 655360  ETA 00:01
```

* Drop one or more files on the terminal window to send them. Most terminals
  paste the path and antwire recognises it.
* `/send a.jpg b.pdf` sends a batch. `/accept` or `/reject` answers every
  pending offer. `/cancel` stops all transfers.
* Files land in the `downloads` folder of `antwire.ini`. An existing file is
  never overwritten.
* A broken transfer resumes where it stopped the next time the same file is
  sent, after checking that the part already received is the same.
* Every file is checked with SHA-256 before it is saved and the receiver
  confirms it to the sender.

## Writing a BBS room

A room is a folder with a `main.rhai` script, some art and a `data/` folder
for what visitors write. A long room can be split over several files, such
as `menu.rhai` and `games.rhai` next to `main.rhai`. Every `.rhai` file of
the folder is part of the room and its functions can be called from all
the others. The API is in [SPEC.md](SPEC.md#4-bbs-rooms). Three
examples come with antwire:

* [examples/guess](examples/guess), Guess the Number: a title in ANSI art,
  a number from 1 to 100 to find with "too low" and "too high" as hints
  and the best score of the room. About a hundred lines, the place to start.
* [examples/winter](examples/winter), Winter Wonderlands: an animated
  snowstorm over a cabin, a message base with topics and replies, textfiles
  to read or download, a page for the sysop who may invite you to a chat and
  a chat line in the style of the X.25 chats of the early nineties. There
  is no public room on the line, only 14 numbered callers. You talk in
  private by number and the messages wait in one big queue, a text file in
  `data/`. Each screen has a small file of its own, start from `main.rhai`.
  See below for its moderation.
* [examples/videotel](examples/videotel), Videotel: three pages of the
  Italian videotex of the eighties, an index, the weather and the news,
  all invented. They are real CEPT pages of 40 by 24 with mosaic pictures,
  written by `pages.py`. A digit picks a page, `*number#` goes to any page
  and `#` to the next one, as on the old keypads. `show()` also draws
  Minitel pages saved as `.vdt`, for example from the miedit editor.

In a topic of Winter Wonderlands D deletes your own messages. Who started the
topic can also delete all of it, replies included.

### Moderation

A room open to everybody sooner or later meets somebody who fills it with
rubbish, by hand or with a program. Winter Wonderlands can make new authors
wait for the sysop. It is off by default. To turn it on:

* in `moderation.rhai` write `true` instead of `false` in `moderated()`
* in `sysops.txt` write your fingerprint, `antwire id` shows it. Use the one
  of the computer you visit the room from. Each line is one sysop

There is nothing to restart. Everybody can still enter and read. A new
author leaves one message and nobody sees it until a sysop enters the room
and presses A for approve. From then on the author writes freely and can use
the chat line. In a topic X hides every message of an author, or shows them
again. At most 20 new authors wait at a time and new identities do not help
a spammer. What was written before stays visible.

It is all in the script. To have it in a room of yours copy the ideas of
`moderation.rhai`.

### Trying a room

All three examples are commented line by line to be read as a lesson, Guess
the Number first. The everyday loop while you write a room:

```console
cp -r examples/guess myroom      # start from an example
antwire check myroom             # mistakes, with line and column
antwire room myroom              # try it in the terminal, F10 leaves
```

* `antwire check` compiles the script, shows the wrong line with a mark
  under it and a hint for the usual mistakes, then runs a short test visit
  without touching `data/`.
* `debug("x is " + x)` anywhere in the script shows a note in the bottom
  line of `antwire room`. Visitors never see it.
* A hosted room reads `main.rhai` again at every visit. Edit it and the
  next visitor gets the new version, no restart needed.

To host it, set `enabled = yes`, `path` and `kind` in the `[bbs]` section, then keep
`antwire serve` running. Up to 16 visitors at once. A room offers downloads
with `offer("pub/file.zip")` and the visitor answers in the status line.

```rust
fn main() {
    cls();
    show("welcome.ans");
    print("Hello " + user().name + "!\n");
    key();
}
```

Art files can be UTF-8 or classic CP437 `.ans` files, which are converted on
the fly. Use the 16 base colors for the best results on every system.

## Other commands

```console
antwire serve                  # run without interface, for routers and BBS hosts
antwire -c other.ini id        # use another configuration file
antwire nick ada               # the name, written in antwire.ini
antwire -v serve               # log failed handshakes and gossip too
```

The home tab shows how full the colony is, as `colony 812/1000`. So does
`antwire ants`. A colony holds 1000 active ants. When it is full a new ant
waits outside and the home tab says so. It gets in as soon as a seat frees
up.

Rooms are drawn on 80 columns and 25 rows, plus a status line, and the
interface adds two rows of tabs above them. A smaller window is asked to
grow when a room opens and gets its size back at the end. The macOS
Terminal and many Linux terminals do it. Where the terminal refuses, the
status line says how big the window is and how big it should be.

`antwire serve` writes its log on standard error, each line with the time
in UTC. The interface and room visits write it to `antwire.log` in the
configuration folder instead. This way it never lands on the screen. Past 1 MB
the file becomes `antwire.log.1` and a new one starts.

### Moving an identity

```console
antwire export ada.key             # on the old computer
antwire import ada.key             # on the new one
antwire import ada.key --replace   # over an identity already there
```

The file holds the private key and the name. Whoever has it is
you, so keep it secret and delete it once imported. `--replace` keeps the
old identity as `identity.key.bak`, or `.bak.1`, `.bak.2` and so on. No
backup is ever overwritten.

Run an identity in one place at a time. Two copies online split the calls
between them. When a node sees another copy of itself, the status line
starts with `SAME IDENTITY ONLINE ELSEWHERE` and the log says how it found
out. The warning goes away 30 minutes after the other copy stops.

### Coming from 1.x

antwire 2.0 does not talk to 1.x nodes. Update every node of yours. On
its first start a 1.x node keeps its keys, adds the proof of work and gets
a new fingerprint, once. The ants and the contacts known by 1.x stay aside
as `ants.cache.1` and `known_nodes.1`. Give your friends your new
digits. A key file exported by 1.x still
imports. Start scripts that pass `--name` must use `antwire nick` instead.

## Building

```console
git clone --recurse-submodules https://github.com/flareita/antwire
cargo build --release
cargo test --workspace
```

The protocol lives in its own crate and repository, `pheromone`, checked out
as a submodule in the folder of the same name. In a copy cloned without
`--recurse-submodules` run `git submodule update --init` first. It finds the colony, keeps the node reachable behind NAT and opens
encrypted sessions by name. The program on top of it only sees names, keys
and the chat, file and BBS messages, never a socket or a control message.
`cargo test -p pheromone` tests the protocol alone.
pheromone is licensed under Apache-2.0 alone, see `pheromone/LICENSE`.

## Copyright

Copyright (c) 2026 flare ([antwire.flare.it](https://antwire.flare.it)). All
rights reserved.

antwire is source available, not open source. You may run it, in a company
too, read its code and write rooms of your own. You may not change it, fork
it or distribute it. Selling it or selling support for it needs a commercial
license from the author. Reports of defects are welcome, patches are not
accepted. The terms are in [LICENSE](LICENSE).
