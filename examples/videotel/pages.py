#!/usr/bin/env python3
"""Writes the three pages of the Videotel example as CEPT files.

    python3 pages.py

1.cept is the index, 2.cept the weather, 3.cept the news. Everything on
them is invented. Change the texts below and run it again: the room shows
the new pages at the next visit.

A CEPT page is a stream of bytes for a screen of 40 columns and 24 rows:
letters, a few control codes and attributes. This script writes only what
the pages need:

    CS                  clear the screen
    US row col          move the cursor, both counted from 0x41
    ESC 0x40+c          serial attribute: text in color c from now on
    ESC 0x50+c          serial attribute: mosaic in color c from now on
    ESC 0x5d            the background takes the current color
    SS2 accent letter   an accented letter, like e with a grave accent

Every attribute takes one cell, shown as a space, and lasts to the end of
the row. Colors: 0 black, 1 red, 2 green, 3 yellow, 4 blue, 5 magenta,
6 cyan, 7 white.
"""

from pathlib import Path

BLACK, RED, GREEN, YELLOW, BLUE, MAGENTA, CYAN, WHITE = range(8)

CS, US, ESC, SS2 = 0x0C, 0x1F, 0x1B, 0x19

# The accents of the supplementary set, for the Italian letters.
ACCENTS = {"à": (0x41, "a"), "è": (0x41, "e"), "é": (0x42, "e"), "ì": (0x41, "i"),
           "ò": (0x41, "o"), "ù": (0x41, "u"), "È": (0x41, "E")}

# A font of 3 by 5 dots, enough for the titles: '#' is a dot.
FONT = {
    "C": [".##", "#..", "#..", "#..", ".##"],
    "D": ["##.", "#.#", "#.#", "#.#", "##."],
    "E": ["###", "#..", "##.", "#..", "###"],
    "I": ["###", ".#.", ".#.", ".#.", "###"],
    "L": ["#..", "#..", "#..", "#..", "###"],
    "M": ["#.#", "###", "###", "#.#", "#.#"],
    "N": ["##.", "#.#", "#.#", "#.#", "#.#"],
    "O": [".#.", "#.#", "#.#", "#.#", ".#."],
    "T": ["###", ".#.", ".#.", ".#.", ".#."],
    "V": ["#.#", "#.#", "#.#", "#.#", ".#."],
    "Z": ["###", "..#", ".#.", "#..", "###"],
    " ": ["...", "...", "...", "...", "..."],
}


def at(row, col):
    return bytes([US, 0x41 + row, 0x41 + col])


def text(color, s):
    """An attribute for the color, then the text with its accents."""
    out = bytearray([ESC, 0x40 + color])
    for ch in s:
        if ch == "°":
            out += bytes([SS2, 0x30])
        elif ch in ACCENTS:
            accent, letter = ACCENTS[ch]
            out += bytes([SS2, accent, ord(letter)])
        else:
            out += ch.encode("ascii")
    return bytes(out)


def band(row, color, ink, s):
    """A whole row on a colored background."""
    s = s[: 40 - 3]
    return at(row, 0) + bytes([ESC, 0x40 + color, ESC, 0x5D]) + text(ink, s.ljust(37))


def sextant_code(v):
    """The mosaic code of a cell with these dots: 1 top left, 2 top right,
    4 and 8 the middle row, 16 and 32 the bottom row."""
    return 0x20 + (v & 0x1F) + (0x40 if v & 0x20 else 0)


def mosaic(row, col, color, dots):
    """Draws a picture of dots, 2 by 3 of them in each cell, starting at
    row and col. The attribute goes in the cell before col."""
    height = (len(dots) + 2) // 3
    width = (max(len(line) for line in dots) + 1) // 2
    out = bytearray()
    for r in range(height):
        out += at(row + r, col - 1) + bytes([ESC, 0x50 + color])
        for c in range(width):
            v = 0
            for bit, (dx, dy) in enumerate([(0, 0), (1, 0), (0, 1), (1, 1), (0, 2), (1, 2)]):
                y, x = r * 3 + dy, c * 2 + dx
                if y < len(dots) and x < len(dots[y]) and dots[y][x] == "#":
                    v |= 1 << bit
            out.append(sextant_code(v))
    return bytes(out)


def big(word, wide=1, tall=1):
    """The dots of a word in the 3 by 5 font, each dot wide by tall."""
    rows = []
    for y in range(5):
        line = ""
        for ch in word:
            line += "".join(dot * wide for dot in FONT[ch][y]) + "." * wide
        for _ in range(tall):
            rows.append(line)
    return rows


def header(page):
    right = f"*{page}#   L.   0"
    return band(0, BLUE, WHITE, " VIDEOTEL" + right.rjust(28))


def footer():
    return band(23, GREEN, BLACK, " 0 Indice   # Avanti   *n# Pagina")


def wrap(s, width):
    lines, line = [], ""
    for word in s.split():
        if line and len(line) + 1 + len(word) > width:
            lines.append(line)
            line = word
        else:
            line = f"{line} {word}" if line else word
    return lines + [line]


# --------------------------------------------------------------- pictures

SUN = [
    "....#....#....#.....",
    "......#######.......",
    "..#..#########..#...",
    ".....#########......",
    "..#..#########..#...",
    "......#######.......",
    "....#....#....#.....",
]

CLOUD = [
    "....................",
    "......####..........",
    "....########.####...",
    "..##################",
    ".###################",
    "..##################",
    "....................",
]

RAIN = [
    "......####..........",
    "....########.####...",
    "..##################",
    "..##################",
    "....................",
    "...#...#...#...#....",
    "..#...#...#...#.....",
    ".#...#...#...#......",
]

ANTENNA = [
    "..#.........#..",
    "...#.......#...",
    "....#.....#....",
    ".....#...#.....",
    "......###......",
    "...#########...",
    "..#.........#..",
    "..#.#######.#..",
    "..#.#.....#.#..",
    "..#.#.....#.#..",
    "..#.#######.#..",
    "..#.........#..",
    "...#########...",
]


# ------------------------------------------------------------------ pages

def index():
    p = bytes([CS]) + header(1)
    p += mosaic(2, 4, YELLOW, big("VIDEOTEL", 2, 2))
    p += at(7, 0) + text(WHITE, " Benvenuto nel servizio Videotel.")
    p += at(8, 0) + text(WHITE, " Scegli una pagina:")
    p += band(10, YELLOW, BLUE, " 2  METEO     il tempo in Italia")
    p += band(12, CYAN, BLUE, " 3  NOTIZIE   le notizie del giorno")
    p += mosaic(15, 13, CYAN, ANTENNA)
    p += at(15, 21) + text(WHITE, "Digita il numero")
    p += at(16, 21) + text(WHITE, "della pagina, o")
    p += at(17, 21) + text(WHITE, "*numero# come sul")
    p += at(18, 21) + text(WHITE, "vecchio terminale.")
    p += at(21, 0) + text(MAGENTA, " Meteo e notizie sono inventati.")
    return p + footer()


CITIES = [
    ("Torino", "sereno", 2, 11, YELLOW), ("Milano", "nebbia", 1, 8, WHITE),
    ("Venezia", "nuvoloso", 3, 9, WHITE), ("Bologna", "variabile", 2, 10, CYAN),
    ("Firenze", "sereno", 4, 13, YELLOW), ("Roma", "sereno", 7, 16, YELLOW),
    ("Napoli", "pioggia", 9, 15, CYAN), ("Bari", "variabile", 8, 14, CYAN),
    ("Palermo", "sereno", 12, 18, YELLOW), ("Cagliari", "ventoso", 10, 16, WHITE),
]


def weather():
    p = bytes([CS]) + header(2)
    p += mosaic(2, 2, CYAN, big("METEO", 2))
    p += at(2, 24) + text(WHITE, "Previsioni")
    p += at(3, 24) + text(WHITE, "per l'Italia")
    for col, label, pic, color, sky in [(1, "OGGI", SUN, YELLOW, "sereno"),
                                        (14, "DOMANI", CLOUD, WHITE, "nuvoloso"),
                                        (27, "DOPODOMANI", RAIN, CYAN, "pioggia")]:
        p += at(5, col) + text(GREEN, label)
        p += mosaic(6, col + 1, color, pic)
        p += at(9, col) + text(color, sky)
    p += band(11, GREEN, BLACK, " CITTA'      CIELO        MIN  MAX")
    for i, (city, sky, low, high, color) in enumerate(CITIES):
        line = f"{city:<12}{sky:<12}{low:>4}°{high:>4}°"
        p += at(12 + i, 0) + text(color, "   " + line)
    return p + footer()


NEWS = [
    ("FORMICHE IN RETE",
     "Una colonia di formiche ha collegato il formicaio alla rete. Il sysop: "
     "si entra solo con le antenne."),
    ("TRENO IN ANTICIPO",
     "Stupore in stazione: il regionale delle 7.12 è arrivato con due minuti "
     "di anticipo."),
    ("CALCIO",
     "I Pinguini battono 3 a 2 i Fenicotteri in trasferta. Decide un gol di "
     "testa al novantesimo."),
    ("TORNA IL MODEM",
     "Nelle scuole torna il fischio del modem a 1200 baud. Più bello della "
     "musica, dicono i ragazzi."),
]


def news():
    p = bytes([CS]) + header(3)
    p += mosaic(2, 2, MAGENTA, big("NOTIZIE", 2))
    row = 5
    for title, body in NEWS:
        p += at(row, 0) + text(YELLOW, " " + title)
        row += 1
        for line in wrap(body, 37):
            p += at(row, 0) + text(WHITE, " " + line)
            row += 1
    if row > 21:
        raise SystemExit(f"the news take {row - 5} rows, at most 16 fit")
    p += at(21, 0) + text(MAGENTA, " Notizie inventate per l'esempio.")
    return p + footer()


if __name__ == "__main__":
    here = Path(__file__).resolve().parent
    for name, page in [("1.cept", index()), ("2.cept", weather()), ("3.cept", news())]:
        (here / name).write_bytes(page)
        print(f"{name}: {len(page)} bytes")
