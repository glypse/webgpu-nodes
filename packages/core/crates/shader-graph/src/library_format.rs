//! The library's compact form, which `build.rs` writes from `src/library/*.json` and
//! `library_reader` loads: what both sides agree on.
//!
//! ```text
//! file    := strings, count, group*                    one per library file, in menu order
//! group   := group-string header len definition        the file's object without its definition,
//!                                                      then the definition, `len` bytes of it
//! strings := count, string*                            most used first
//! string  := TEXT len bytes
//!          | UUID 16 bytes
//! value   := NULL | FALSE | TRUE
//!          | UINT n | NEGATIVE !n | FLOAT 8 bytes
//!          | STRING string-index
//!          | ARRAY len value*
//!          | OBJECT len (string-index value)*
//!          | NODE delta | EDGE delta                   the ids the group builder derives
//!          | INPUT key | OUTPUT key | TYPE key           from the group's id and a name
//!          | REROUTE node key | LINK node key
//! ```
//!
//! The layout's numbers are LEB128 varints. A UUID of the library that the group builder
//! (`stable_id`) made from a name is written as the name and made again when it loads: the ids
//! are most of what the library's JSON holds once it is compressed, and they don't compress.
//! A node's or link's number is kept as the step from the last one of its kind, which is mostly
//! none.

pub const TEXT: u8 = 0;
pub const UUID: u8 = 1;

pub const NULL: u8 = 0;
pub const FALSE: u8 = 1;
pub const TRUE: u8 = 2;
pub const UINT: u8 = 3;
pub const NEGATIVE: u8 = 4;
pub const FLOAT: u8 = 5;
pub const STRING: u8 = 6;
pub const ARRAY: u8 = 7;
pub const OBJECT: u8 = 8;
/// The `n`th node of the group, as a step from the last node's number plus one.
pub const NODE: u8 = 9;
pub const EDGE: u8 = 10;
/// The handle of the input, output or type variable whose key is the string that follows.
pub const INPUT: u8 = 11;
pub const OUTPUT: u8 = 12;
pub const TYPE: u8 = 13;
/// What splitting the links out of node `n`'s handle (a string) makes: a reroute, and its link.
pub const REROUTE: u8 = 14;
pub const LINK: u8 = 15;

/// The name the builder derives the id of the `n`th node of `group` from.
pub fn node_key(group: &str, n: u64) -> String {
    format!("{group}/node/{n}")
}

pub fn edge_key(group: &str, n: u64) -> String {
    format!("{group}/edge/{n}")
}

/// The name of a handle (`INPUT`, `OUTPUT`) or type variable (`TYPE`).
pub fn keyed_key(group: &str, tag: u8, key: &str) -> Option<String> {
    let part = match tag {
        INPUT => "in",
        OUTPUT => "out",
        TYPE => "type",
        _ => return None,
    };
    Some(format!("{group}/{part}/{key}"))
}

/// The name of the reroute or link (`REROUTE`, `LINK`) that takes the links out of `handle`
/// of the node whose id is `node`.
pub fn branch_key(group: &str, tag: u8, node: &str, handle: &str) -> Option<String> {
    let part = match tag {
        REROUTE => "reroute",
        LINK => "link",
        _ => return None,
    };
    Some(format!("{group}/branch/{part}/{node}\0{handle}"))
}

/// A UUID-shaped id from the SHA-1 of `key`: the group builder's `stable_id`.
pub fn stable_id(key: &str) -> [u8; 36] {
    let digest = sha1_smol::Sha1::from(key).digest().bytes();
    let hex = |i: usize| -> [u8; 2] {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        [
            DIGITS[usize::from(digest[i] >> 4)],
            DIGITS[usize::from(digest[i] & 15)],
        ]
    };
    // The builder takes characters of the digest's hex text: 0..8, 8..12, 13..16, 17..20, 20..32.
    // The text's character `c` is the high half of byte `c / 2` when even, else the low half.
    let mut text = [0u8; 40];
    for i in 0..20 {
        let pair = hex(i);
        text[2 * i] = pair[0];
        text[2 * i + 1] = pair[1];
    }
    let variant_nibble = text[16];
    let variant = (digit_value(variant_nibble) & 0x3) | 0x8;
    let mut out = [b'-'; 36];
    out[0..8].copy_from_slice(&text[0..8]);
    out[9..13].copy_from_slice(&text[8..12]);
    out[14] = b'4';
    out[15..18].copy_from_slice(&text[13..16]);
    out[19] = b"0123456789abcdef"[usize::from(variant)];
    out[20..23].copy_from_slice(&text[17..20]);
    out[24..36].copy_from_slice(&text[20..32]);
    out
}

fn digit_value(digit: u8) -> u8 {
    match digit {
        b'0'..=b'9' => digit - b'0',
        _ => digit - b'a' + 10,
    }
}

/// The text of the 16 bytes of a UUID.
pub fn uuid_text(bytes: &[u8; 16]) -> [u8; 36] {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = [b'-'; 36];
    let mut at = 0;
    for (i, byte) in bytes.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            at += 1;
        }
        out[at] = DIGITS[usize::from(byte >> 4)];
        out[at + 1] = DIGITS[usize::from(byte & 15)];
        at += 2;
    }
    out
}
