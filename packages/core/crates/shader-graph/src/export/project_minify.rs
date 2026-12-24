//! The size passes over `project.bin`'s content, applied before its sections
//! are written: shader text loses its comments and indentation, generated names
//! become short ones, and the file is deflated behind its own magic.

use std::collections::{HashMap, HashSet};
use std::io::Write;

use flate2::Compression;
use flate2::write::DeflateEncoder;
use serde_json::Value;

/// The magic of a compressed project file: the bytes after it are deflate-raw
/// of a `player_plan::file` container.
pub const MAGIC: [u8; 4] = *b"WGNZ";

/// The object members whose strings are WGSL or GLSL source.
const SHADER_KEYS: [&str; 3] = ["code", "vertexSource", "fragmentSource"];

/// `container` behind `MAGIC`, deflated.
pub(super) fn compress(container: &[u8]) -> Vec<u8> {
    let mut encoder = DeflateEncoder::new(MAGIC.to_vec(), Compression::best());
    encoder
        .write_all(container)
        .expect("writing to memory does not fail");
    encoder.finish().expect("finishing in memory does not fail")
}

/// Removes every object member named `key`, at any depth.
pub(super) fn remove_members(value: &mut Value, key: &str) {
    match value {
        Value::Object(map) => {
            map.remove(key);
            for child in map.values_mut() {
                remove_members(child, key);
            }
        }
        Value::Array(items) => {
            for item in items {
                remove_members(item, key);
            }
        }
        _ => {}
    }
}

/// Drops the comments and the indentation of each shader string, and its blank
/// lines. Line breaks stay, since GLSL's preprocessor lines end at them.
pub(super) fn strip_shader_text(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                match child {
                    Value::String(text) if SHADER_KEYS.contains(&key.as_str()) => {
                        let stripped = strip(text);
                        *text = stripped;
                    }
                    other => strip_shader_text(other),
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                strip_shader_text(item);
            }
        }
        _ => {}
    }
}

fn strip(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    for line in without_comments(code).lines() {
        let line = line.trim();
        if !line.is_empty() {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn without_comments(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    let mut rest = code;
    while let Some(start) = rest.find("//").into_iter().chain(rest.find("/*")).min() {
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
        if tail.starts_with("//") {
            rest = tail.find('\n').map_or("", |end| &tail[end..]);
        } else {
            let end = tail[2..].find("*/").map_or(tail.len(), |end| end + 4);
            out.extend(tail[..end].chars().filter(|&c| c == '\n'));
            rest = &tail[end..];
        }
    }
    out.push_str(rest);
    out
}

/// Applies `f` to every string in `value`, object keys included.
fn for_each_text(value: &mut Value, f: &mut impl FnMut(&str) -> String) {
    match value {
        Value::String(text) => {
            let next = f(text.as_str());
            *text = next;
        }
        Value::Array(items) => {
            for item in items {
                for_each_text(item, f);
            }
        }
        Value::Object(map) => {
            let entries = std::mem::take(map);
            for (key, mut child) in entries {
                for_each_text(&mut child, f);
                map.insert(f(&key), child);
            }
        }
        _ => {}
    }
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `text` with each maximal identifier-like run replaced by what `f` writes for
/// it. Runs are slices of `text`, so no word is copied to be read.
fn map_words(text: &str, mut f: impl FnMut(&str, &mut String)) -> String {
    let mut out = String::with_capacity(text.len());
    let mut start = None;
    for (i, c) in text.char_indices() {
        if is_word(c) {
            start.get_or_insert(i);
            continue;
        }
        if let Some(s) = start.take() {
            f(&text[s..i], &mut out);
        }
        out.push(c);
    }
    if let Some(s) = start {
        f(&text[s..], &mut out);
    }
    out
}

/// A name the export generates from a node or port's uuid, and so has no
/// meaning to the player: `u_`, `v_` or `h_` then a uuid with underscores, and
/// the groups' names.
fn is_generated(word: &str) -> bool {
    let bytes = word.as_bytes();
    if bytes.len() >= 38 && matches!(bytes[0], b'u' | b'v' | b'h') && bytes[1] == b'_' {
        return is_uuid(&bytes[2..38]);
    }
    word.starts_with("group_h_std_") || word.starts_with("GroupOutputs_h_std_")
}

/// Whether `bytes` is a uuid with `_` for its hyphens.
fn is_uuid(bytes: &[u8]) -> bool {
    bytes.iter().enumerate().all(|(i, &c)| match i {
        8 | 13 | 18 | 23 => c == b'_',
        _ => c.is_ascii_hexdigit(),
    })
}

/// A short identifier that no WGSL or GLSL keyword or built-in starts with: a
/// `_` and base-36 digits.
fn short_name(mut n: usize) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut digits = Vec::new();
    loop {
        digits.push(DIGITS[n % 36]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    digits.push(b'_');
    digits.reverse();
    String::from_utf8(digits).expect("ASCII digits")
}

/// Renames every generated name across `values` to a short one, the same way
/// everywhere, so the sections still refer to each other. The most used names
/// get the shortest.
pub(super) fn shorten_names(values: &mut [&mut Value]) {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut taken: HashSet<String> = HashSet::new();
    for value in values.iter_mut() {
        for_each_text(value, &mut |text: &str| {
            map_words(text, |word, out| {
                if !taken.contains(word) {
                    taken.insert(word.to_owned());
                }
                if is_generated(word) {
                    *counts.entry(word.to_owned()).or_default() += 1;
                }
                out.push_str(word);
            })
        });
    }

    let mut ranked: Vec<(String, usize)> = counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut names: HashMap<String, String> = HashMap::new();
    let mut next = 0;
    for (name, _) in ranked {
        let short = loop {
            let candidate = short_name(next);
            next += 1;
            if !taken.contains(&candidate) {
                break candidate;
            }
        };
        names.insert(name, short);
    }

    for value in values.iter_mut() {
        for_each_text(value, &mut |text: &str| {
            map_words(text, |word, out| {
                out.push_str(names.get(word).map_or(word, String::as_str));
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Read;
    use std::path::Path;

    use base64::Engine as _;
    use flate2::read::DeflateDecoder;
    use player_plan::file::{File, RENDER};
    use serde_json::json;

    use super::*;
    use crate::export::{
        ExportContents, ExportError, ExportMode, ExportOptions, Language, Renderer,
    };
    use crate::graph::{GraphModel, GraphProject};
    use crate::testing::validate_wgsl;

    const LONG: &str =
        "u_5eeb01cf_2b4e_47e8_9c6b_e0714e61a8d0_f42633e7_a5e2_42e5_b0f2_85701ed8bb74";

    #[test]
    fn generated_names_are_the_uuid_ones_and_the_groups() {
        assert!(is_generated(LONG));
        assert!(is_generated("v_6a804070_6d07_4c58_92af_e2829d3608d1_x"));
        assert!(is_generated("h_10d273f3_1052_46cf_9587_c32585b790de_"));
        assert!(is_generated(
            "group_h_std_color_36d81d1fc92bc685__e0_1__u0__x0"
        ));
        assert!(is_generated("GroupOutputs_h_std_color_36d81d1fc92bc685"));
        assert!(!is_generated("runtime_frame_values"));
        assert!(!is_generated("u_short"));
        assert!(!is_generated("_group_0_binding_1_fs"));
    }

    #[test]
    fn a_name_is_shortened_the_same_in_every_section() {
        let mut plan = json!([["uniforms", [[LONG, [1.0]]]]]);
        let mut render = json!({
            "uniforms": { LONG: 0.8 },
            "passes": [{ "program": {
                "code": format!("var {LONG}: f32;\nlet a = {LONG};\n"),
                "frame": { "fields": { "runtime_frame": 1 } },
            } }],
        });
        let mut meta = json!({ "props": { "props": [
            { "name": "color", "binding": { "kind": "uniform", "name": LONG } }
        ] } });
        shorten_names(&mut [&mut plan, &mut render, &mut meta]);

        let name = meta["props"]["props"][0]["binding"]["name"]
            .as_str()
            .expect("a name")
            .to_owned();
        assert!(name.len() < 4, "{name}");
        assert_eq!(plan[0][1][0][0], name.as_str());
        assert_eq!(render["uniforms"][name.as_str()], 0.8);
        assert_eq!(
            render["passes"][0]["program"]["code"],
            format!("var {name}: f32;\nlet a = {name};\n")
        );
        assert_eq!(
            render["passes"][0]["program"]["frame"]["fields"]["runtime_frame"],
            1
        );
    }

    #[test]
    fn a_short_name_never_takes_a_name_already_in_the_text() {
        let mut value = json!(format!("fn _0() {{ {LONG}(); }}"));
        shorten_names(&mut [&mut value]);
        let text = value.as_str().expect("text");
        assert!(text.starts_with("fn _0() "), "{text}");
        assert!(!text.contains(LONG));
    }

    #[test]
    fn shader_text_loses_its_comments_and_indentation() {
        let mut value = json!({ "code": "// c\n  @group(0)\n\tfn f() { /* x\n y */ return 1; } // tail\n\n#version 300 es\n" });
        strip_shader_text(&mut value);
        assert_eq!(
            value["code"],
            "@group(0)\nfn f() {\nreturn 1; }\n#version 300 es\n"
        );
    }

    #[test]
    fn the_file_is_deflated_behind_its_magic() {
        let data = b"abcabcabc".repeat(20);
        let packed = compress(&data);
        assert_eq!(&packed[..4], &MAGIC);
        let mut out = Vec::new();
        DeflateDecoder::new(&packed[4..])
            .read_to_end(&mut out)
            .expect("inflates");
        assert_eq!(out, data);
    }

    fn codes(value: &serde_json::Value, out: &mut Vec<String>) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, child) in map {
                    if key == "code"
                        && let Some(text) = child.as_str()
                    {
                        out.push(text.to_owned());
                    }
                    codes(child, out);
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    codes(item, out);
                }
            }
            _ => {}
        }
    }

    /// Every fixture's export, in each renderer set, decompressed and read.
    #[test]
    fn every_fixture_ships_short_names_and_valid_wgsl() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../fixtures");
        let mut texts = Vec::new();
        for dir in ["gpu", "props", "compatibility"] {
            let mut entries: Vec<_> = fs::read_dir(root.join(dir))
                .expect("the fixture folder")
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.join("project.json").is_file())
                .collect();
            entries.sort();
            for entry in entries {
                texts.push(fs::read_to_string(entry.join("project.json")).expect("project.json"));
            }
        }
        texts.push(fs::read_to_string(root.join("perf/demo.json")).expect("the demo"));

        let mut exported = 0;
        for text in texts {
            let model = GraphModel::new(GraphProject::from_json(&text).expect("loads"));
            for renderers in [
                vec![Renderer::Webgpu],
                vec![Renderer::Webgl2],
                vec![Renderer::Webgpu, Renderer::Webgl2],
            ] {
                let options = ExportOptions {
                    tag: "test-shader".to_owned(),
                    renderers: renderers.clone(),
                    language: Language::Typescript,
                    mode: ExportMode::Npm,
                    framework: None,
                };
                let export = match model.export_project(&options) {
                    Ok(export) => export,
                    Err(ExportError::Incompatible(_)) => continue,
                    Err(other) => panic!("doesn't export: {other}"),
                };
                exported += 1;
                let ExportContents::Base64 { base64 } = &export.files[0].contents else {
                    panic!("the project file is bytes");
                };
                let packed = base64::prelude::BASE64_STANDARD
                    .decode(base64)
                    .expect("base64");
                assert_eq!(&packed[..4], &MAGIC);
                let mut container = Vec::new();
                DeflateDecoder::new(&packed[4..])
                    .read_to_end(&mut container)
                    .expect("inflates");
                let file = File::read(&container).expect("a project file");
                let render: serde_json::Value =
                    serde_json::from_slice(file.section(RENDER).expect("render")).expect("JSON");

                let mut long = Vec::new();
                let mut scan = render.clone();
                for_each_text(&mut scan, &mut |text: &str| {
                    map_words(text, |word, out| {
                        if is_generated(word) {
                            long.push(word.to_owned());
                        }
                        out.push_str(word);
                    })
                });
                assert!(long.is_empty(), "{text:.80}: {long:?}");

                let mut wgsl = Vec::new();
                codes(&render, &mut wgsl);
                let wants_wgsl = renderers.contains(&Renderer::Webgpu);
                assert_eq!(!wgsl.is_empty(), wants_wgsl, "{renderers:?}");
                for code in &wgsl {
                    validate_wgsl(code);
                }
            }
        }
        assert!(exported > 0);
    }
}
