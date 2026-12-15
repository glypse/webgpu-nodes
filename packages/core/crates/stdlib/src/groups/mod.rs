//! The standard library's groups whose numbers Rust computes. Each one's
//! `.wgn` source is generated from its description here (`generate`), and
//! every other group of the library is written in its source directly.

mod blur;
mod color;
mod helpers;
mod motion;
mod noise;

use crate::builder::GroupSpec;

/// Every group Rust describes: the generated ones.
pub fn all() -> Vec<GroupSpec> {
    let mut groups = color::all();
    groups.extend(blur::all());
    groups.extend(motion::all());
    groups.extend(noise::all());
    groups
}
