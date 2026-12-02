/// A UUID-shaped id from the SHA-1 of `key`, as the TypeScript builder derives
/// them: building twice gives the same ids, and a key names one node, link or
/// handle of one group.
pub fn stable_id(key: &str) -> String {
    let hex = sha1_smol::Sha1::from(key).digest().to_string();
    let variant = (u8::from_str_radix(&hex[16..17], 16).unwrap_or(0) & 0x3) | 0x8;
    format!(
        "{}-{}-4{}-{variant:x}{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[13..16],
        &hex[17..20],
        &hex[20..32],
    )
}

/// The handle id of the input or output `key` of group `group`.
pub fn handle_id(group: &str, input: bool, key: &str) -> String {
    let side = if input { "in" } else { "out" };
    stable_id(&format!("{group}/{side}/{key}"))
}
