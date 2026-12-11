//! Custom element names: the rules of the HTML standard, restricted to ASCII.

use super::ExportError;

/// Names the HTML standard reserves, which no custom element may take.
const RESERVED: &[&str] = &[
    "annotation-xml",
    "color-profile",
    "font-face",
    "font-face-src",
    "font-face-uri",
    "font-face-format",
    "font-face-name",
    "missing-glyph",
];

pub fn validate(tag: &str) -> Result<&str, ExportError> {
    let mut chars = tag.chars();
    let starts = chars.next().is_some_and(|c| c.is_ascii_lowercase());
    let valid = starts
        && tag.contains('-')
        && tag
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '.' | '_'));
    if !valid {
        return Err(ExportError::TagName(tag.to_owned()));
    }
    if RESERVED.contains(&tag) {
        return Err(ExportError::ReservedTag(tag.to_owned()));
    }
    Ok(tag)
}

/// The tag's words in PascalCase: `my-shader` is `MyShader`.
pub fn class_name(tag: &str) -> String {
    tag.split(['-', '.', '_'])
        .filter(|w| !w.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            chars
                .next()
                .map(|first| first.to_ascii_uppercase().to_string() + chars.as_str())
                .unwrap_or_default()
        })
        .collect()
}
