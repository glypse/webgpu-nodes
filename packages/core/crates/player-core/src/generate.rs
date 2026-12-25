//! Generates the TypeScript the player shares with the core: the reader of the command
//! list from `commands::OPS`, and the colour constants from `graph-math`.
//! Native only: it isn't part of the player's WebAssembly.

use std::fmt::Write;

use graph_math::color::SRGB_TO_DISPLAY_P3;

use crate::commands::{
    COLOUR_SPACES, FORMAT_NAMES, Field, MEDIA_VIDEO, MEDIA_WAIT, OPS, TARGET_SURFACE,
    TARGET_TEXTURE,
};

/// The TypeScript module that decodes a command list, as the file the player
/// commits to `packages/player/src/generated/commands.ts`.
pub fn typescript_reader() -> String {
    let mut out = String::new();
    out.push_str(
        "// Generated from packages/core/crates/player-core/src/commands.rs by its tests.\n\
         // Regenerate with `UPDATE_GENERATED=1 cargo test -p player-core`; do not edit.\n\n",
    );
    out.push_str("/** The opcode of each command, as its first word. */\n");
    out.push_str("export const OP = {\n");
    for op in OPS {
        let _ = writeln!(out, "\t{}: {},", ident(op.name), op.code);
    }
    out.push_str("} as const;\n\n");
    push_list(&mut out, "FORMATS", FORMAT_NAMES.iter().copied());
    push_list(&mut out, "COLOUR_SPACES", COLOUR_SPACES.iter().copied());
    let _ = write!(
        out,
        "/** The target kinds of `PRESENT`. */\nexport const TARGET_KIND = {{\n\ttexture: {TARGET_TEXTURE},\n\tsurface: {TARGET_SURFACE},\n}} as const;\n\n\
         /** The flags of `REQUEST_MEDIA`. */\nexport const MEDIA_FLAG = {{\n\tvideo: {MEDIA_VIDEO},\n\twait: {MEDIA_WAIT},\n}} as const;\n\n"
    );

    out.push_str("/** A decoded command: its op and its fields. */\nexport type Command =\n");
    for op in OPS {
        let _ = write!(out, "\t| {{ op: \"{}\"", ident(op.name));
        for field in op.fields {
            match field {
                Field::U32(name) | Field::F32(name) => {
                    let _ = write!(out, "; {name}: number");
                }
                Field::List { name, .. } => {
                    let _ = write!(out, "; {name}: number[]");
                }
            }
        }
        out.push_str(" }\n");
    }
    out.push_str(";\n\n");

    out.push_str(WORD_READERS);
    out.push_str(
        "/**\n * Decodes the commands in `words` from `start` to `end`. `words` and `floats` are\n * views of one buffer, a `Uint32Array` and a `Float32Array`.\n */\n",
    );
    out.push_str(
        "export function decodeCommands(\n\twords: Uint32Array,\n\tfloats: Float32Array,\n\tstart = 0,\n\tend = words.length,\n): Command[] {\n\tconst commands: Command[] = [];\n\tlet at = start;\n\twhile (at < end) {\n\t\tconst op = word(words, at);\n\t\tconst length = word(words, at + 1);\n\t\tswitch (op) {\n",
    );
    for op in OPS {
        let _ = writeln!(out, "\t\t\tcase OP.{}: {{", ident(op.name));
        let mut names = Vec::new();
        // Each field sits at `at + 2 + fixed` words, plus the lengths of the lists before it.
        let mut fixed = 2;
        let mut lists: Vec<&str> = Vec::new();
        for field in op.fields {
            let mut offset = format!("at + {fixed}");
            for count in &lists {
                let _ = write!(offset, " + {count}");
            }
            match *field {
                Field::U32(name) => {
                    let _ = writeln!(out, "\t\t\t\tconst {name} = word(words, {offset});");
                    fixed += 1;
                    names.push(name.to_owned());
                }
                Field::F32(name) => {
                    let _ = writeln!(out, "\t\t\t\tconst {name} = float(floats, {offset});");
                    fixed += 1;
                    names.push(name.to_owned());
                }
                Field::List { name, count } => {
                    let _ = writeln!(
                        out,
                        "\t\t\t\tconst {name} = wordList(words, {offset}, {count});"
                    );
                    lists.push(count);
                    names.push(name.to_owned());
                }
            }
        }
        let _ = writeln!(
            out,
            "\t\t\t\tcommands.push({{ op: \"{}\", {} }});\n\t\t\t\tbreak;\n\t\t\t}}",
            ident(op.name),
            names.join(", ")
        );
    }
    out.push_str(
        "\t\t\tdefault:\n\t\t\t\tthrow new Error(`Unknown command ${String(op)} at word ${String(at)}`);\n\t\t}\n\t\tat += length;\n\t}\n\treturn commands;\n}\n",
    );
    out
}

const WORD_READERS: &str = "function wordList(words: Uint32Array, from: number, count: number): number[] {\n\tconst list: number[] = [];\n\tfor (let at = from; at < from + count; at++) list.push(word(words, at));\n\treturn list;\n}\n\nfunction word(words: Uint32Array, at: number): number {\n\tconst value = words[at];\n\tif (value === undefined) throw new RangeError(`Command word ${String(at)} is past the end`);\n\treturn value;\n}\n\nfunction float(floats: Float32Array, at: number): number {\n\tconst value = floats[at];\n\tif (value === undefined) throw new RangeError(`Command word ${String(at)} is past the end`);\n\treturn value;\n}\n\n";

fn push_list<'a>(out: &mut String, name: &str, items: impl Iterator<Item = &'a str>) {
    let _ = writeln!(out, "export const {name} = [");
    for item in items {
        let _ = writeln!(out, "\t\"{item}\",");
    }
    out.push_str("] as const;\n\n");
}

/// The camel-case name of an op, as the TypeScript side spells it.
fn ident(name: &str) -> &str {
    name
}

/// The commands as text, one per line, for traces: the op's name, then its fields by name.
pub fn format_commands(words: &[u32]) -> String {
    let mut out = String::new();
    let mut at = 0;
    while at + 1 < words.len() {
        let op = words[at];
        let length = words[at + 1] as usize;
        let Some(def) = OPS.iter().find(|d| d.code == op) else {
            let _ = writeln!(out, "unknown op {op} at word {at}");
            break;
        };
        let mut p = at + 2;
        let mut parts = Vec::new();
        let mut counts = std::collections::BTreeMap::new();
        for field in def.fields {
            match *field {
                Field::U32(name) => {
                    let value = words[p];
                    counts.insert(name, value as usize);
                    parts.push(format!("{name}={value}"));
                    p += 1;
                }
                Field::F32(name) => {
                    let value = f32::from_bits(words[p]);
                    parts.push(format!("{name}={value}"));
                    p += 1;
                }
                Field::List { name, count } => {
                    let n = counts.get(count).copied().unwrap_or(0);
                    let items: Vec<String> = words[p..p + n].iter().map(u32::to_string).collect();
                    parts.push(format!("{name}=[{}]", items.join(" ")));
                    p += n;
                }
            }
        }
        let _ = writeln!(out, "{} {}", def.name, parts.join(" "));
        at += length;
    }
    out
}

/// The TypeScript module of the colour constants the player's presentation uses, as the file
/// the player commits to `packages/player/src/generated/colour.ts`.
pub fn typescript_colour() -> String {
    let mut out = String::new();
    out.push_str(
        "// Generated from packages/core/crates/graph-math/src/color/display.rs by player-core's tests.\n\
         // Regenerate with `UPDATE_GENERATED=1 cargo test -p player-core`; do not edit.\n\n",
    );
    out.push_str(
        "/** Linear sRGB to linear Display P3, row by row, as `graph-math` defines it. */\n",
    );
    out.push_str("export const SRGB_TO_DISPLAY_P3 = [\n");
    for row in SRGB_TO_DISPLAY_P3 {
        let items: Vec<String> = row.iter().map(|v| format!("{v:?}")).collect();
        let _ = writeln!(out, "\t[{}],", items.join(", "));
    }
    out.push_str("] as const;\n");
    out
}
