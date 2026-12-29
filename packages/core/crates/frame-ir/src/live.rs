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
//! | `touch.<i>.x`, `touch.<i>.y`            | where finger `i` is, or last was, in UV space  | 0.5     |
//! | `touch.<i>.down`                        | 1 while the finger touches                     | 0       |
//! | `touch.<i>.pressed`                     | 1 for the frame it landed                      | 0       |
//! | `touch.<i>.pressure`                    | 0 to 1, as the screen reports it               | 0       |
//! | `touch.<i>.id`                          | counts up from 1 for each landing; kept after the finger lifts | 0 |
//! | `touch.count`                           | the fingers down, whatever their index         | 0       |
//! | `gamepad.<i>.connected`                 | 1 for a gamepad with the standard mapping      | 0       |
//! | `gamepad.<i>.left.x`, `.left.y`, `.right.x`, `.right.y` | a stick, -1 to 1, y up, as the gamepad reports it: the node applies its dead zone | 0 |
//! | `gamepad.<i>.trigger.left`, `.trigger.right` | 0 to 1                                    | 0       |
//! | `gamepad.<i>.dpad.x`, `gamepad.<i>.dpad.y` | -1, 0 or 1, y up                            | 0       |
//! | `gamepad.<i>.button.<name>`             | 1 while the button is held                     | 0       |
//! | `track.<t>.<p>.<set>.<point>.x`, `.y`   | where a tracked point is, in UV space as its source shows it | 0.5 |
//! | `track.<t>.<p>.<set>.<point>.depth`     | the model's relative depth, scaled as x is, larger is nearer | 0 |
//! | `track.<t>.<p>.<set>.<point>.metres.x`, `.y`, `.z` | the point in metres from the hips or the hand's centre, y up (body and hands) | 0 |
//! | `track.<t>.<p>.<set>.<point>.confidence`, `.seen` | how sure the model is, 0 to 1; 1 when seen in this frame | 0 |
//! | `track.<t>.<p>.expression.<key>`        | an expression's amount, 0 to 1                 | 0       |
//!
//! `<button>` is `left`, `middle` or `right`. `<i>` is a finger's index, 0 to 9 (a landing finger
//! takes the lowest free one and keeps it until it lifts), or a gamepad's, 0 to 3. `<name>` is one
//! of `GAMEPAD_BUTTONS`, named by position on the standard mapping: `south` is the bottom button
//! of the four on the right (A, Cross). A tracked point's names are made by [`crate::tracking`]: `<t>` is
//! a tracker's id (`tracking::tracker_id`), `<p>` a person's index, `<set>` and `<point>` the
//! parts of `tracking::name`. Their number is too large to list in `names`; `default_of` answers
//! them all.
//!
//! # Kinds
//!
//! A name is of one [`Kind`], which says how a recording of it (`recording.rs`) is played at a
//! frame rate other than the one it was made at: a *level* (a position, a held state) is the last
//! value at or before the frame; an *event* (`pressed`) is a pulse none may be lost from; a *sum*
//! (the wheel) is the movement since the frame before, so the frames add up to the same total.
//! [`kind_of`] is the one place that says which a name is.

/// The names of the cursor's buttons, in the order the Cursor node lists their outputs.
pub const CURSOR_BUTTONS: [&str; 3] = ["left", "middle", "right"];

/// What a button reports, as the last part of its name.
pub const CURSOR_BUTTON_STATES: [&str; 2] = ["down", "pressed"];

pub const CURSOR_X: &str = "cursor.x";
pub const CURSOR_Y: &str = "cursor.y";
pub const CURSOR_INSIDE: &str = "cursor.inside";
pub const CURSOR_WHEEL_X: &str = "cursor.wheel.x";
pub const CURSOR_WHEEL_Y: &str = "cursor.wheel.y";

/// How many fingers a Touch can follow, and so the indices `touch.<i>` takes.
pub const TOUCH_FINGERS: usize = 10;

/// What a finger reports besides its position and the count, as the last part of its name.
pub const TOUCH_CHANNELS: [&str; 4] = ["down", "pressed", "pressure", "id"];

pub const TOUCH_COUNT: &str = "touch.count";

/// How many gamepads a Gamepad can read, and so the indices `gamepad.<i>` takes.
pub const GAMEPADS: usize = 4;

/// The gamepad's buttons by position on the standard mapping, in the order the Gamepad node lists
/// its outputs: its four face buttons, bumpers, select, start and stick presses.
pub const GAMEPAD_BUTTONS: [&str; 10] = [
    "south",
    "east",
    "west",
    "north",
    "leftbumper",
    "rightbumper",
    "select",
    "start",
    "leftstick",
    "rightstick",
];

/// The gamepad's name for `channel`: `connected`, `left.x`, `trigger.left`, `button.south`...
pub fn gamepad(index: usize, channel: &str) -> String {
    format!("gamepad.{index}.{channel}")
}

/// The name of a finger's `channel` (`x`, `y`, or one of `TOUCH_CHANNELS`).
pub fn touch(index: usize, channel: &str) -> String {
    format!("touch.{index}.{channel}")
}

/// The name of what `state` (`down` or `pressed`) says of `button`.
pub fn cursor_button(button: &str, state: &str) -> String {
    format!("cursor.{button}.{state}")
}

/// How a plan names the media of a Webcam node, in the place an asset's id goes: the project has
/// no asset of this name, and the host answers it with the camera's picture. Not a live value:
/// it is a texture, read like an image's.
pub const CAMERA_PREFIX: &str = "camera:";

/// The media name of a camera: `camera:mirror:<device>` or `camera:plain:<device>`. `device` is
/// the browser's id for it, or empty for the default camera. Two nodes naming the same one share
/// a stream, and the picture is flipped horizontally (`mirror`) when it is uploaded.
pub fn camera_source(device: &str, mirror: bool) -> String {
    let flip = if mirror { "mirror" } else { "plain" };
    format!("{CAMERA_PREFIX}{flip}:{device}")
}

/// The device and whether it is mirrored, when `name` is a camera's media name.
pub fn camera_of(name: &str) -> Option<(&str, bool)> {
    let rest = name.strip_prefix(CAMERA_PREFIX)?;
    let (flip, device) = rest.split_once(':')?;
    match flip {
        "mirror" => Some((device, true)),
        "plain" => Some((device, false)),
        _ => None,
    }
}

/// How a live value behaves between frames, and so how a recording of it is played at other
/// frame rates than its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A position or a held state: its value is the last one at or before the frame.
    Level,
    /// A pulse (`pressed`): 1 for the frame an event shows, none lost.
    Event,
    /// A movement since the last frame (the wheel): the frames' values add up to its total.
    Sum,
}

/// The kind of the live value `name`.
pub fn kind_of(name: &str) -> Kind {
    if name.ends_with(".pressed") {
        Kind::Event
    } else if name.starts_with("cursor.wheel.") {
        Kind::Sum
    } else {
        Kind::Level
    }
}

/// The held state an event implies, which is down on the frame the event shows (a press shorter
/// than a frame still has its button down for that one): `cursor.left.down` for
/// `cursor.left.pressed`.
pub fn held_by_event(name: &str) -> Option<String> {
    name.strip_suffix(".pressed")
        .map(|rest| format!("{rest}.down"))
}

/// Whether `name` is let go of once a recording has ended: a button, a finger or a trigger no
/// longer pressed, where a position stays where it was last.
pub fn released_at_end(name: &str) -> bool {
    name.ends_with(".down")
        || name == TOUCH_COUNT
        || (name.starts_with("gamepad.")
            && (name.contains(".button.") || name.contains(".trigger.")))
}

/// The value a live value has until a host gives it one.
pub fn default_of(name: &str) -> f64 {
    match name {
        CURSOR_X | CURSOR_Y => 0.5,
        _ if name.starts_with("touch.") && (name.ends_with(".x") || name.ends_with(".y")) => 0.5,
        _ if name.starts_with("track.") && (name.ends_with(".x") || name.ends_with(".y")) => {
            // The metres' own x and y rest at zero.
            if name.ends_with("metres.x") || name.ends_with("metres.y") {
                0.0
            } else {
                0.5
            }
        }
        _ => 0.0,
    }
}

/// Every name the table defines, with its default.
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
    for finger in 0..TOUCH_FINGERS {
        for channel in ["x", "y"] {
            all.push((touch(finger, channel), 0.5));
        }
        for channel in TOUCH_CHANNELS {
            all.push((touch(finger, channel), 0.0));
        }
    }
    all.push((TOUCH_COUNT.to_owned(), 0.0));
    for pad in 0..GAMEPADS {
        let mut channels = vec!["connected".to_owned()];
        for side in ["left", "right"] {
            channels.push(format!("{side}.x"));
            channels.push(format!("{side}.y"));
            channels.push(format!("trigger.{side}"));
        }
        channels.extend(["dpad.x".to_owned(), "dpad.y".to_owned()]);
        channels.extend(GAMEPAD_BUTTONS.iter().map(|b| format!("button.{b}")));
        for channel in channels {
            all.push((gamepad(pad, &channel), 0.0));
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_camera_names_its_device_and_mirroring_and_nothing_else_is_one() {
        for (device, mirror) in [("", true), ("a1:b2", false), ("0f/x", true)] {
            let name = camera_source(device, mirror);
            assert_eq!(camera_of(&name), Some((device, mirror)), "{name}");
        }
        assert_eq!(camera_of("camera:other:x"), None);
        assert_eq!(camera_of("camera:mirror"), None);
        assert_eq!(camera_of("photo"), None);
    }

    #[test]
    fn the_cursor_and_the_fingers_rest_in_the_centre_and_everything_else_at_zero() {
        assert_eq!(default_of(CURSOR_X), 0.5);
        assert_eq!(default_of(CURSOR_Y), 0.5);
        assert_eq!(default_of("touch.3.x"), 0.5);
        assert_eq!(default_of("touch.3.y"), 0.5);
        assert_eq!(default_of("touch.3.pressure"), 0.0);
        assert_eq!(default_of("gamepad.0.left.x"), 0.0);
        assert_eq!(default_of("track.a1b2c3d4.0.body.nose.x"), 0.5);
        assert_eq!(default_of("track.a1b2c3d4.0.body.nose.y"), 0.5);
        assert_eq!(default_of("track.a1b2c3d4.0.body.nose.metres.x"), 0.0);
        assert_eq!(default_of("track.a1b2c3d4.0.body.nose.metres.y"), 0.0);
        assert_eq!(default_of("track.a1b2c3d4.0.body.nose.depth"), 0.0);
        assert_eq!(default_of("track.a1b2c3d4.0.expression.jawopen"), 0.0);
        for (name, default) in names() {
            assert_eq!(default_of(&name), default, "{name}");
        }
        assert_eq!(default_of("nobody.knows"), 0.0);
    }

    #[test]
    fn a_name_is_a_level_unless_it_is_a_pulse_or_a_movement() {
        assert_eq!(kind_of("cursor.x"), Kind::Level);
        assert_eq!(kind_of("cursor.left.down"), Kind::Level);
        assert_eq!(kind_of("touch.3.id"), Kind::Level);
        assert_eq!(kind_of("gamepad.0.button.south"), Kind::Level);
        assert_eq!(kind_of("cursor.right.pressed"), Kind::Event);
        assert_eq!(kind_of("touch.3.pressed"), Kind::Event);
        assert_eq!(kind_of("cursor.wheel.x"), Kind::Sum);
        assert_eq!(kind_of("cursor.wheel.y"), Kind::Sum);
        let kinds: Vec<_> = names().into_iter().map(|(n, _)| kind_of(&n)).collect();
        assert_eq!(
            kinds.iter().filter(|k| **k == Kind::Event).count(),
            3 + TOUCH_FINGERS
        );
        assert_eq!(kinds.iter().filter(|k| **k == Kind::Sum).count(), 2);
    }

    #[test]
    fn an_event_implies_the_button_held_for_its_frame_and_buttons_come_up_at_the_end() {
        assert_eq!(
            held_by_event("cursor.left.pressed").as_deref(),
            Some("cursor.left.down")
        );
        assert_eq!(
            held_by_event("touch.2.pressed").as_deref(),
            Some("touch.2.down")
        );
        assert_eq!(held_by_event("cursor.x"), None);
        for (name, _) in names() {
            if kind_of(&name) == Kind::Event {
                let held = held_by_event(&name).expect("an event has its held state");
                assert!(names().iter().any(|(n, _)| *n == held), "{held}");
            }
        }
        for name in [
            "cursor.left.down",
            "touch.1.down",
            "touch.count",
            "gamepad.2.button.start",
            "gamepad.0.trigger.right",
        ] {
            assert!(released_at_end(name), "{name}");
        }
        for name in [
            "cursor.x",
            "cursor.inside",
            "touch.1.x",
            "touch.1.id",
            "gamepad.0.left.x",
            "gamepad.0.connected",
        ] {
            assert!(!released_at_end(name), "{name}");
        }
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
