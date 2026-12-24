# antwire, version 2.0

This document describes what antwire carries over pheromone, its protocol:
chats, files and BBS rooms. How nodes find each other, open encrypted
connections and reach each other behind NAT is in `pheromone/SPEC.md`.

All integers are big endian. Strings are UTF-8 prefixed by a `u16` length.
Byte strings are prefixed by a `u32` length.

## 1. Goals

* A single small binary for Linux, macOS and Windows.
* One TCP port for everything (default 11011, configurable). It is above
  1024 so no root is needed and it is unassigned by IANA.
* Post-quantum key exchange, authenticated nodes, negotiated cipher.
* Three uses: chat, file transfer and BBS rooms written in Rhai.
* No central server. Nodes learn about each other by gossip.
* Nodes behind NAT, even carrier grade NAT, can be reached without a relay.
* People see names and countries. A node's address reaches only the routers
  it talks to and the nodes it accepted a session with, never the rest of
  the colony.

Non goals: anonymity (routers see addresses and so does whoever you accept
a session with), relaying session data, group chat outside BBS rooms.


## 2. On pheromone

antwire nodes form the pheromone network `antwire` with pheromone 2.0 and
its defaults: keys of 24 bits of work, one record a minute, 1000 active
ants. Nodes of 1.x cannot talk to them.

* **Services.** A chat is service 1, a room visit service 2. A node
  refuses any other service.
* **Flags.** Bit 0 of the record flags says the node hosts a room, bit 1
  that someone at its interface takes chats, bit 3 that the room is a
  program (ROOM), not a BBS. Bit 2 is the offline flag of the protocol.
* **Calls.** A room visit is let in at once when the node hosts a room. A
  chat rings only when the interface runs (see Chat). Every other call is
  declined.
* **Country.** With `geolocate = yes` the node asks
  `https://ifconfig.co/country-iso` through the system `curl` at start. If
  that fails it uses `country` from the configuration. The service sees
  the node's IP address and a VPN changes the answer.
* **Names.** A node is shown as `name@digits` everywhere: the home list,
  tabs, questions, `antwire ants` and the `name` that `user()` and
  `sysop()` give a room. The name comes from `[node] name`, `ant` when
  missing, in lower case. `antwire nick` writes it there, `/nick` also
  changes it in the running node, at most once a minute.
* **Trust.** A connection to a bare address shows the fingerprint and the
  user confirms. A key we do not know with the name and digits of one we
  know is stopped with a warning.

## 3. Messages

The plaintext of a frame is one byte of type followed by the payload. These
types are application types of pheromone. Open, Close, Ping and Pong come
from the protocol.

| Type | Name | Payload |
|---|---|---|
| 0x10 | Chat | text string, at most 4 KiB |
| 0x11 | ChatAccept | empty. The node called accepts the chat |
| 0x20 | FileOffer | id u32, name string, size u64, sha256 32 bytes |
| 0x21 | FileAccept | id u32, offset u64, SHA-256 of the first `offset` bytes (zeros if none) |
| 0x22 | FileReject | id u32 |
| 0x23 | FileData | id u32, bytes (at most 32 KiB) |
| 0x24 | FileEnd | id u32. From the sender: all data sent. From the receiver: checked and saved |
| 0x25 | FileFrom | id u32, offset u64: where the sender starts |
| 0x26 | FileCancel | id u32, reason string. Either side stops a transfer |
| 0x30 | BbsOut | bytes (UTF-8 with ANSI escapes) |
| 0x31 | BbsKey | key string, see below |
| 0x32 | BbsResize | cols u16, rows u16 |
| 0x33 | BbsChat | empty. The sysop, answering a page, invites the visitor to open a chat with the host |
| 0x34 | BbsTitle | title string, at most 32 characters, empty when the room has none. Since 1.1.1 |

Unknown types are ignored so newer nodes can talk to older ones.

### Chat

Chats and files exist only in the interface. A node without it, such as
`antwire serve` or `antwire bbs`, declines a chat and the caller hears
`not available`. The interface sets the chat flag in its record (bit 1)
and does not call a node without it.

Every chat is one to one and starts only when the person called accepts.
After Open the caller sends nothing but Close until it gets ChatAccept. The
node called asks its person, showing the caller's name, country and
whether its key is known, new or changed, never its address. The person
is asked while the call rings, before any connection exists (see Opening a session by name in the
protocol).
The session that follows gets ChatAccept right after Open. A chat opened
to a bare address with `/connect` is asked after Open and answered with
ChatAccept or Close.

Whatever the reason of a no, the caller only learns `not available`:

* the person said no
* nobody answered within 60 seconds
* another request is already waiting
* a chat with this node is open
* this node was declined or unanswered in the last 5 minutes
* this node is blocked, or new while new nodes wait after a block

The person called sees the real reason. A no goes out after a random delay
of 5 to 60 seconds so a decline looks like an absence.

A caller that closes while it rings withdraws the question. Accepting a
first contact remembers its key in `known_nodes`. Room visits are not
asked about: many visitors may be in a room at once.

A blocked node is refused before anything else, chats and room visits alike.
A session it opened by address gets Close with `not available`. The blocked
nodes are in `blocked` and the favorites in `favorites`, next to
`antwire.ini`, one per line: the fingerprint without spaces and the name.
Only the fingerprint counts. Each file holds at most 1000 nodes. A `blocked`
file that cannot be read stops the start.

After a block at the interface, nodes never seen before are refused the
same way for 30 minutes. Never seen means not in the colony or in a tab at
the time of the block, not in `visitors`, not in `known_nodes` and not a
favorite. A block
during the wait starts the 30 minutes again and keeps the nodes seen before
the first one. The wait is only in memory. It ends when nobody is blocked.

`antwire block` and `antwire unblock` write the same file. A running node
looks at it every few seconds, sends a node just blocked out of the room and
starts the wait. `visitors` holds the last visit of up to 1000 visitors of
the room, one per line: fingerprint, name and Unix time. Never an address.

Text is shown with every control character removed. An accepted chat
works both ways, either side may send at any time and either side may
close it at any moment with Close. Files are offered only inside an
accepted chat and each one is still accepted on its own.

Once a chat is accepted both sides send Ping every 30 seconds and answer
Pong, which also keeps NAT mappings open. A chat silent for 90 seconds lost
its connection and ends. A quiet chat with both sides there never ends on
its own.

### Files

Transfers follow the spirit of ZMODEM: batches, resume after a broken
connection, a checksum over the whole file and a final confirmation.

```
sender                                    receiver
  FileOffer (name, size, SHA-256)  ------>
                                   <------  FileAccept (offset, prefix hash)
  FileFrom (offset or 0)           ------>
  FileData ... FileData            ------>
  FileEnd                          ------>
                                   <------  FileEnd (checked and saved)
```

* The receiver must accept each offer. Nothing is saved otherwise.
* Several offers may be pending at once, at most 8 files arrive at the same
  time.
* Data goes to `name.part` in the downloads folder. When an offer arrives for
  a name whose `.part` exists, the receiver accepts at its length and sends
  the SHA-256 of what it has. The sender resumes there only if its own first
  bytes have the same hash, otherwise it sends FileFrom 0 and the receiver
  starts over. Like ZRPOS, without trusting a stale file.
* The receiver checks size and SHA-256 over the whole file, then renames it
  and confirms with FileEnd. A mismatch removes the `.part` file and cancels.
  Each frame is also authenticated by the session cipher.
* The name is reduced to its last path part. Control characters and the
  characters `<>:"|?*` become `_`, Windows reserved names get a `_` prefix
  and an existing file is never overwritten (`name (1).ext`).
* Offers and data share the connection with chat. Chunks are at most 32 KiB
  so chat stays responsive during a transfer.
* A cancelled transfer keeps its `.part` file so a later offer resumes it.

Clients show progress like `sz` and `rz`:

```
Receiving: photo.jpg  [#############.......]  67%  Bytes Received: 1376256/2048000  BPS: 655360  ETA 00:01
```

Dropping a file on the terminal sends it. Terminals paste the path of a
dropped file in different ways: in quotes, with backslash escapes (not on
Windows) or as a `file://` URI. A chat line made only of existing files is
read as a drop.

### BBS

The client sends key names in BbsKey, either a single character or one of `enter`,
`esc`, `tab`, `backspace`, `delete`, `up`, `down`, `left`, `right`, `home`,
`end`, `pgup`, `pgdn`. Function keys never leave the client.

The client never writes BbsOut to the real terminal. It feeds it to a virtual
screen (`vt100` crate) and draws only characters, the 16 base colors and bold.
A remote room therefore cannot change the window title, touch the clipboard
or send any other escape sequence to the user's terminal.

The host sends BbsTitle right after Open, with the `title` of its
configuration, empty when there is none. The visitor cleans it of control,
bidi and invisible characters and keeps it in `titles` in its
configuration folder, by fingerprint. Its lists show the title next to the
name of a room it visited and nothing for the others. A title never
travels in records or gossip so nobody can show words to the whole colony.
An empty title forgets the old one. A 1.1.0 visitor ignores the message.

## 4. BBS rooms

A room is a folder with a `main.rhai` script and any `.ans` or text files it
shows. Each visitor gets a fresh script run in its own thread. The script
starts at `fn main()`.

A long room can be split over several files. Every `.rhai` file of the
folder is part of the room, not those in subfolders and not links. Each one
is compiled on its own, so errors name their file and line, then they are
joined: a function written in one file can be called from all the others.
The same function, by name and number of parameters, may not be written in
two files. `fn main()` stays in `main.rhai`. At most 64 files and 1 MiB of
scripts.

### API

| Function | Description |
|---|---|
| `cls()` | clear the screen |
| `at(x, y)` | move the cursor, both counted from 1 |
| `color(fg)`, `color(fg, bg)` | 16 colors by name: `black`, `red`, `green`, `yellow`, `blue`, `magenta`, `cyan`, `white`, the `bright_` variants and `default` |
| `print(text)` | write text |
| `show(file)` | write a file. CP437 files are converted to UTF-8 and SAUCE data is stripped. A `.cept` or `.vdt` file is a videotex page, see below |
| `key()` | wait for a key, returns its name |
| `wait(ms)` | wait at most `ms` milliseconds (20 to 10 000) for a key. Returns its name or `""`. For animations |
| `input(prompt, max)` | read a line of at most `max` characters. The arrows, Home, End, Delete and Backspace edit it anywhere, also when it takes more rows |
| `append(file, line)` | add a line to a file in `data/` |
| `lines(file, n)` | the last `n` lines of a file in `data/` |
| `since(file, pos)` | the lines added to a file in `data/` after byte `pos`, as a map with `lines` and `next`, the position for the next call. `-1` starts at the end, like `tail -f` |
| `join(place, max)` | take the lowest free numbered seat in a place of the room, `0` when all `max` are taken (at most 64) |
| `who(place)` | the visitors sitting in a place, as maps with `number`, `name` and `country` |
| `leave(place)` | give the seat back. Ending the visit gives back every seat |
| `get(key)`, `set(key, value)` | small key/value store in `data/kv.ini` |
| `files(dir)` | list the files of a folder inside the room |
| `read(file)` | a text file of the room as an array of lines, to page through it |
| `offer(file)` | offer a file of the room to the visitor. Waits until it is declined (false) or received and checked (true) |
| `user()` | visitor's `name` (as `name@digits`), `fingerprint` and `country` as a map |
| `now()` | Unix time |
| `date(t)` | Unix time `t` as a map with `year`, `month`, `day`, `hour`, `minute`, `second` and `weekday` (1 Monday to 7 Sunday), in UTC. For another time zone add its offset to `t`, for example `date(now() + 3600)` for Italy in winter |
| `time(year, month, day)`, `time(year, month, day, hour, minute, second)` | the Unix time of a date in UTC. An error when the date does not exist. Years from 1 to 9999 |
| `days_in_month(year, month)` | 28 to 31 |
| `sqrt`, `sin`, `cos`, `tan`, `abs`, `floor`, `ceiling`, `round`, `to_float`, `to_int`, `parse_float`, `PI()`, `E()` and the others of Rhai | math on whole numbers and decimals. A number with a point, such as `2.5`, is a decimal |
| `random(min, max)` | a random integer from `min` to `max`, both included. An error when `min` is larger than `max` |
| `sysop()` | the host's `name` and `here`, true while the host runs the interface and can take a chat |
| `page(text)` | one line for the sysop, at most 200 characters with control characters removed. True when the sysop is at the interface and got it. False when away or over the limits. The script can then keep the line with `append`. At most one page per visitor in 10 minutes and 20 per hour for the whole room |
| `bye()` | end the session |
| `debug(value)` | a note for the author: shown in the status line by `antwire room` and printed by `antwire check`, never sent to visitors |

### Videotex pages

`show` draws a file whose name ends in `.cept` as a videotex page in the
CEPT format (T/CD 06-01), the one of Videotel and Bildschirmtext. The page
takes 40 columns and 24 rows in the middle of the screen, from column 21.
It may use text, cursor moves and positioning, repetition, the four
character sets with their shifts, the accents of the supplementary set,
block mosaics and the colors of serial and parallel attributes. Mosaics
become the block sextants of Unicode (U+1FB00 to U+1FB3B), the same cells
of 2 by 3. The terminal needs a font with them. Redefined characters
(DRCS), palettes, sizes, flashing and separated mosaics are ignored.

A file whose name ends in `.vdt` is a Minitel page (Teletel, the profile 2
of CEPT), the format of the pages made with miedit and similar editors.
It takes 40 columns and 25 rows from column 21, the service row 0
included. It may use text, cursor moves, US positioning, CSI moves,
repetition, the semigraphic set, the accents and symbols of G2, colors,
inverse video and masking. As on a Minitel a background starts at the
next space or mosaic and attributes start again at US, RS and FF. PRO
commands, transparency and DRCS are skipped. Sizes, flashing,
underlining and separated mosaics are ignored.

### Limits

Rhai can do nothing on its own: no files, no network, no processes. It only
reaches the functions above. The engine is set up with:

* at most 1 000 000 operations between two waits for input
* strings up to 64 KiB, arrays and maps up to 10 000 items
* call depth up to 32, `eval` and `import` disabled
* whole numbers of 64 bits and decimals (`f64`), no closures. `7 / 2` is 3,
  `7.0 / 2` is 3.5
* the standard library of Rhai without blobs and bit fields
* at most 1 MiB of output between two waits for input. A `wait` that ends
  without a key gives back only 250 operations and 64 bytes for each
  millisecond waited. An animation cannot flood the visitor or keep the host
  busy
* `show` and `read` take files up to 256 KiB
* paths resolved and checked to stay inside the room folder
* `append` lines up to 1 KiB, data files up to 1 MiB, at most 1000 writes per
  session. The data folder holds at most 1000 files and `append` stops at
  32 MiB in all. A full file whose name ends in `.log` becomes `.log.1`, in
  place of the older one, and a new one starts. A log takes at most 2 MiB
* `lines` reads the file backwards from its end, as tail does. A long file
  costs only the lines asked for. It gives at most 60 KiB, the newest lines.
  `since` gives at most 60 KiB too and the rest at the next call
* key/value store up to 1000 keys, values up to 1 KiB
* idle visitors dropped after 15 minutes, at most 16 visitors at once
* the host sends Ping every 30 seconds and the visitor answers Pong. A
  visitor silent for 90 seconds is gone, even when its connection was never
  closed. Its seats are freed
* keys up to 64 bytes and at most 50 per second, with bursts up to 256 for
  pasted text. At most 256 keys wait for the script. Extra keys are dropped
  and a visitor who sees 1000 keys dropped is sent away for flooding

A script that breaks a limit ends with an error shown to the visitor. The
node keeps running.

### Visiting

`antwire bbs <name@digits>` opens a BBS session and shows the room on an 80x25
virtual screen with a status line below. F10 leaves. A file offered by the
room is asked about in the status line (y or n, the key stays local) and
transfer progress shows there too. Rooms only send files: an offer from a
visitor is always rejected. Without the interface the visitor cannot chat.

A page reaches the sysop at the interface as a question: invite this
visitor to a chat? On yes the host sends BbsChat in the room session. This
way it reaches visitors behind NAT too. The visitor's interface asks whether
to open the chat and its node calls the host. The host lets that call in
without a second question for 2 minutes. Without the interface a page is
only a line in the log.

A visit is a direct session like a chat. The host sees the visitor's
address and the visitor sees the host's. A user that hosts a room shows
its address to every visitor, since a room accepts visits without asking. `antwire room <folder>` runs a room locally, without network,
to try it while writing it. `antwire check <folder>` compiles the room,
reports errors with their line and runs a short visit without keys in a
scratch data folder. Each visit reads `main.rhai` again. A hosted room
changes without a restart.

## 5. Configuration

`antwire.ini` lives in the user configuration folder (`~/.config/antwire` on
Linux, `~/Library/Application Support/antwire` on macOS,
`%APPDATA%\antwire` on Windows) or wherever `--config` points.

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
title = Winter Wonderlands
```

`lan = yes` keeps a node on its local network. It accepts connections only
from local addresses (loopback, the private IPv4 ranges, IPv4 and IPv6 link
local, IPv6 unique local), connects only to them and drops every record
with a direct endpoint outside them. Geolocation and port mapping are off.
Nothing changes on the wire: a local colony is an ordinary colony whose
addresses are all private.

The format uses `[section]` headers, `key = value` lines, comments starting with
`;` or `#`. Unknown keys are ignored.

## 6. Later

* Live multi-user rooms: an `event()` call that returns either a key or a
  message posted by another visitor with `say(text)`. The chat line in
  Winter Wonderlands shows that `since()` and a text file already go a long
  way.
