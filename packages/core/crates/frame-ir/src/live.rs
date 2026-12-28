//! Live values: numbers the host measures outside the plan (where the cursor is, whether a
//! button is down) and gives the frame before each one. A program reads one by its name through
//! [`Source::Live`](crate::Source::Live), and a host that knows nothing leaves each at its
//! default, which this table gives, so a project draws what its defaults say.
//!
//! # Names
//!
//! A name is stable text for one number: `<device>[.<index>].<channel>`, lowercase, dots between
//! the parts. A device with several of a kind (a finger, a gamepad, a body point) puts its index
//! after the device (`touch.0.x`); a channel may have parts of its own (`cursor.left.down`). A
//! vector is read as several names (`cursor.x`, `cursor.y`), never as one. Booleans are 0 or 1.
//! Positions are in UV space, as the UV node: origin bottom left, y up, and not clamped to the
//! canvas. This table is the one place a name is written down; a device adds its names here.
//!
//! | Name                                    | Value                                          | Default |
//! | --------------------------------------- | ---------------------------------------------- | ------- |
//! | `cursor.x`, `cursor.y`                  | the position, in UV space                      | 0.5     |
//! | `cursor.inside`                         | 1 over the canvas                              | 0       |
//! | `cursor.wheel.x`, `cursor.wheel.y`      | wheel movement over the canvas since the last frame, in canvas pixels, y up | 0 |
//! | `cursor.<button>.down`                  | 1 while a press that began over the canvas lasts | 0     |
//! | `cursor.<button>.pressed`               | 1 for the frame the button went down           | 0       |
//! | `cursor.<button>.released`              | 1 for the frame the button went up             | 0       |
//!
//! `<button>` is `left`, `middle` or `right`.

/// The names of the cursor's buttons, in the order the Cursor node lists their outputs.
pub const CURSOR_BUTTONS: [&str; 3] = ["left", "middle", "right"];

/// What a button reports, as the last part of its name.
pub const CURSOR_BUTTON_STATES: [&str; 3] = ["down", "pressed", "released"];

pub const CURSOR_X: &str = "cursor.x";
pub const CURSOR_Y: &str = "cursor.y";
pub const CURSOR_INSIDE: &str = "cursor.inside";
pub const CURSOR_WHEEL_X: &str = "cursor.wheel.x";
pub const CURSOR_WHEEL_Y: &str = "cursor.wheel.y";

/// The name of what `state` (`down`, `pressed` or `released`) says of `button`.
pub fn cursor_button(button: &str, state: &str) -> String {
    format!("cursor.{button}.{state}")
}

/// The value a live value has until a host gives it one.
pub fn default_of(name: &str) -> f64 {
    match name {
        CURSOR_X | CURSOR_Y => 0.5,
        _ => 0.0,
    }
}

/// Every name the table defines, with its default: the cursor's.
pub fn names() -> Vec<(String, f64)> {
    let mut all = vec![
        (CURSOR_X.to_owned(), 0.5),
        (CURSOR_Y.to_owned(), 0.5),
        (CURSOR_INSIDE.to_owned(), 0.0),
        (CURSOR_WHEEL_X.to_owned(), 0.0),
        (CURSOR_WHEEL_Y.to_owned(), 0.0),
    ];
    for button in CURSOR_BUTTONS {
        for state in CURSOR_BUTTON_STATES {
            all.push((cursor_button(button, state), 0.0));
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cursor_rests_in_the_centre_and_everything_else_at_zero() {
        assert_eq!(default_of(CURSOR_X), 0.5);
        assert_eq!(default_of(CURSOR_Y), 0.5);
        for (name, default) in names() {
            assert_eq!(default_of(&name), default, "{name}");
        }
        assert_eq!(default_of("nobody.knows"), 0.0);
    }

    #[test]
    fn names_are_unique_dotted_lowercase_text() {
        let all = names();
        for (name, _) in &all {
            assert!(
                name.split('.').all(|part| !part.is_empty()
                    && part
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())),
                "{name}"
            );
            assert_eq!(all.iter().filter(|(n, _)| n == name).count(), 1, "{name}");
        }
    }
}
