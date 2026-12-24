//! CP437 to UTF-8 conversion for classic `.ans` art.

const HIGH: &str = "ÇüéâäàåçêëèïîìÄÅ\
ÉæÆôöòûùÿÖÜ¢£¥₧ƒ\
áíóúñÑªº¿⌐¬½¼¡«»\
░▒▓│┤╡╢╖╕╣║╗╝╜╛┐\
└┴┬├─┼╞╟╚╔╩╦╠═╬╧\
╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀\
αßΓπΣσµτΦΘΩδ∞φε∩\
≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

/// Returns the text of an art file. SAUCE data (everything after the first
/// 0x1A byte) is dropped. Valid UTF-8 is kept as it is, anything else is
/// read as CP437.
pub fn to_utf8(bytes: &[u8]) -> String {
    let body = match bytes.iter().position(|&b| b == 0x1a) {
        Some(i) => &bytes[..i],
        None => bytes,
    };
    if let Ok(s) = std::str::from_utf8(body) {
        return s.to_string();
    }
    let high: Vec<char> = HIGH.chars().collect();
    body.iter().map(|&b| if b < 0x80 { b as char } else { high[(b - 0x80) as usize] }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_has_128_entries() {
        assert_eq!(HIGH.chars().count(), 128);
    }

    #[test]
    fn converts_blocks_and_strips_sauce() {
        let art = [0x1b, b'[', b'1', b'm', 0xb0, 0xb1, 0xb2, 0xdb, 0x1a, b'S', b'A'];
        assert_eq!(to_utf8(&art), "\x1b[1m░▒▓█");
    }

    #[test]
    fn keeps_utf8() {
        assert_eq!(to_utf8("hello █".as_bytes()), "hello █");
    }
}
