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
                        let mut stripped = strip(text);
                        if key == "vertexSource" {
                            stripped = prune_unused(&stripped);
                        }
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

/// `code` without its comments, indentation and spaces that separate no two
/// tokens, a `#` line on a line of its own.
fn strip(code: &str) -> String {
    let text = without_comments(code);
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            out.push_str(&compact(&run));
            run.clear();
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(line);
            out.push('\n');
        } else {
            run.push(' ');
            run.push_str(line);
        }
    }
    out.push_str(&compact(&run));
    out
}

/// Whether the characters on either side of a space must keep it: two words,
/// or two operators (which would read as one), or a `.` (which may be a number's).
fn keeps_space(before: char, after: char) -> bool {
    const OPERATORS: &str = "+-*/%&|^<>=!?~";
    (is_word(before) && is_word(after))
        || (OPERATORS.contains(before) && OPERATORS.contains(after))
        || before == '.'
        || after == '.'
}

/// `text` with its runs of white space made one space, and that space dropped
/// wherever `keeps_space` says it isn't needed.
fn compact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending = false;
    for c in text.chars() {
        if c.is_whitespace() {
            pending = true;
            continue;
        }
        if pending && out.chars().last().is_some_and(|last| keeps_space(last, c)) {
            out.push(' ');
        }
        pending = false;
        out.push(c);
    }
    out
}

/// A top-level declaration of a GLSL source: its text, and the name a struct or
/// function declares. Declarations that name nothing (`#` lines, precision and
/// `in`/`out` variables) have no name.
struct Declaration<'a> {
    text: &'a str,
    name: Option<&'a str>,
    /// A struct or function: removable when nothing kept refers to it.
    removable: bool,
}

/// Splits a comment-free GLSL source into its top-level declarations, which
/// end at a `;` or a closing brace, or at the end of a `#` line.
fn declarations(source: &str) -> Vec<Declaration<'_>> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        let end = match c {
            b'\n' if depth == 0 && starts_line_directive(&bytes[start..i]) => Some(i + 1),
            b'{' => {
                depth += 1;
                None
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    // A struct's `};` takes its `;` with it.
                    Some(if bytes.get(i + 1) == Some(&b';') {
                        i + 2
                    } else {
                        i + 1
                    })
                } else {
                    None
                }
            }
            b';' if depth == 0 => Some(i + 1),
            _ => None,
        };
        if let Some(end) = end {
            let text = source[start..end].trim();
            if !text.is_empty() {
                out.push(declared(text));
            }
            start = end;
            i = end;
            continue;
        }
        i += 1;
    }
    let rest = source[start..].trim();
    if !rest.is_empty() {
        out.push(declared(rest));
    }
    out
}

/// Whether a declaration's text, so far, is a `#` line.
fn starts_line_directive(text: &[u8]) -> bool {
    text.iter().find(|c| !c.is_ascii_whitespace()) == Some(&b'#')
}

/// What a declaration's text declares: a struct's name, or a function's.
fn declared(text: &str) -> Declaration<'_> {
    if let Some(name) = text
        .strip_prefix("struct ")
        .and_then(|rest| rest.split(|c: char| !is_word(c)).next())
        .filter(|n| !n.is_empty())
    {
        return Declaration {
            text,
            name: Some(name),
            removable: true,
        };
    }
    let head = text.split(['{', ';']).next().unwrap_or(text);
    let is_function = text.contains('{') && head.contains('(') && !text.starts_with('#');
    let name = is_function
        .then(|| {
            let before = head.split('(').next()?.trim_end();
            let end = before.len();
            let start = before.rfind(|c: char| !is_word(c)).map_or(0, |i| i + 1);
            (start < end).then(|| &before[start..end])
        })
        .flatten();
    Declaration {
        text,
        name,
        removable: is_function,
    }
}

/// `source` without the structs and functions that nothing it keeps refers to,
/// so a stage keeps only what its `main` uses. Declarations that name nothing,
/// and `main`, are always kept.
fn prune_unused(source: &str) -> String {
    let declarations = declarations(source);
    let mut kept: Vec<bool> = declarations
        .iter()
        .map(|d| !d.removable || d.name == Some("main"))
        .collect();
    loop {
        let mut referenced: HashSet<&str> = HashSet::new();
        for (d, _) in declarations.iter().zip(&kept).filter(|(_, k)| **k) {
            referenced.extend(d.text.split(|c: char| !is_word(c)));
        }
        let mut changed = false;
        for (i, d) in declarations.iter().enumerate() {
            if kept[i] {
                continue;
            }
            if d.name.is_some_and(|name| referenced.contains(name)) {
                kept[i] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    declarations
        .iter()
        .zip(&kept)
        .filter(|(_, k)| **k)
        .map(|(d, _)| d.text)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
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
/// meaning to the player: a lowercase letter, `_`, then a uuid with underscores
/// (`u_`, `v_`, `h_`, `f_`, `z_`...), a bare uuid (a node's or resource's id,
/// hyphens made `_`), and the groups' names.
fn is_generated(word: &str) -> bool {
    let bytes = word.as_bytes();
    if bytes.len() >= 38 && bytes[0].is_ascii_lowercase() && bytes[1] == b'_' {
        return is_uuid(&bytes[2..38]);
    }
    if bytes.len() == 36 && is_uuid(bytes) {
        return true;
    }
    word.starts_with("group_h_std_") || word.starts_with("GroupOutputs_h_std_")
}

/// `text` with each hyphenated uuid's hyphens made `_`, so that it is one word.
fn underscore_uuids(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        match rest.get(..36) {
            Some(uuid) if is_hyphenated_uuid(uuid.as_bytes()) => {
                out.push_str(&uuid.replace('-', "_"));
                rest = &rest[36..];
            }
            _ => {
                out.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
    }
    out
}

/// Whether `bytes` is a uuid with its hyphens.
fn is_hyphenated_uuid(bytes: &[u8]) -> bool {
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(i, &c)| match i {
            8 | 13 | 18 | 23 => c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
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

/// The short names the generated names of an export were given, by the name.
pub(super) struct Names(HashMap<String, String>);

impl Names {
    /// `text` with each generated name, and each uuid, written as its short name.
    pub(super) fn text(&self, text: &str) -> String {
        map_words(&underscore_uuids(text), |word, out| {
            out.push_str(self.0.get(word).map_or(word, String::as_str));
        })
    }
}

/// Renames every generated name across `values` to a short one, the same way
/// everywhere, so the sections still refer to each other. The most used names
/// get the shortest.
pub(super) fn shorten_names(values: &mut [&mut Value]) -> Names {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut taken: HashSet<String> = HashSet::new();
    for value in values.iter_mut() {
        for_each_text(value, &mut |text: &str| {
            map_words(&underscore_uuids(text), |word, out| {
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

    let names = Names(names);
    for value in values.iter_mut() {
        for_each_text(value, &mut |text: &str| names.text(text));
    }
    names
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
    use crate::codegen::render_plan_wire_json;
    use crate::export::{
        ExportContents, ExportError, ExportMode, ExportOptions, Language, Renderer,
    };
    use crate::graph::{GraphModel, GraphProject};
    use crate::testing::validate_wgsl;
    use naga::ShaderStage;
    use naga::front::glsl::{Frontend, Options};
    use std::collections::HashMap;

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
        assert!(is_generated(
            "f_a1a14ecf_2c0b_4141_b2f3_16e2ae786f96__aba38609_4491_4ef3_937f_6e95bb8d2994_value"
        ));
        assert!(is_generated("03343f30_d7c5_431e_ba1d_ca1598d2e248"));
        assert!(!is_generated("03343f30_d7c5_431e_ba1d_ca1598d2e24"));
        assert!(!is_generated("runtime_frame_values"));
        assert!(!is_generated("u_short"));
        assert!(!is_generated("_group_0_binding_1_fs"));
    }

    #[test]
    fn a_hyphenated_uuid_is_one_word() {
        assert_eq!(
            underscore_uuids("render:03343f30-d7c5-431e-ba1d-ca1598d2e248:é"),
            "render:03343f30_d7c5_431e_ba1d_ca1598d2e248:é"
        );
        assert_eq!(underscore_uuids("runtime_frame"), "runtime_frame");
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
            "@group(0)fn f(){return 1;}\n#version 300 es\n"
        );
    }

    #[test]
    fn a_vertex_stage_keeps_only_what_its_main_uses() {
        let source = "#version 300 es\nprecision highp float;\nstruct A {\nfloat x;\n};\nstruct B {\nfloat y;\n};\nfloat f(A a) {\nif (a.x > 0.0) {\nreturn a.x;\n}\nreturn 0.0;\n}\nsmooth out vec2 o;\nvoid main() {\nA a = A(1.0);\no = vec2(a.x);\n}\n";
        assert_eq!(
            prune_unused(source),
            "#version 300 es\nprecision highp float;\nstruct A {\nfloat x;\n};\nsmooth out vec2 o;\nvoid main() {\nA a = A(1.0);\no = vec2(a.x);\n}\n"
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
                    touch: None,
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
                if renderers.contains(&Renderer::Webgl2) {
                    let plan = model
                        .render_plan(&crate::export::plan_options(true))
                        .expect("plans");
                    let before = glsl_sources(&render_plan_wire_json(&plan.plan));
                    let after = glsl_sources(&render);
                    assert_eq!(before.len(), after.len(), "{text:.80}: passes");
                    for ((before_vertex, before_fragment), (vertex, fragment)) in
                        before.iter().zip(&after)
                    {
                        check_glsl(Stage::Vertex, before_vertex, vertex);
                        check_glsl(Stage::Fragment, before_fragment, fragment);
                    }
                }
            }
        }
        assert!(exported > 0);
    }

    #[derive(Clone, Copy)]
    enum Stage {
        Vertex,
        Fragment,
    }

    /// Each render pass's GLSL, as (vertex, fragment), in pass order.
    fn glsl_sources(render: &serde_json::Value) -> Vec<(String, String)> {
        fn walk(nodes: &serde_json::Value, out: &mut Vec<(String, String)>) {
            for node in nodes.as_array().into_iter().flatten() {
                match node["kind"].as_str() {
                    Some("render") => {
                        let glsl = &node["program"]["glsl"];
                        if let (Some(v), Some(f)) = (
                            glsl["vertexSource"].as_str(),
                            glsl["fragmentSource"].as_str(),
                        ) {
                            out.push((v.to_owned(), f.to_owned()));
                        }
                    }
                    Some("loop") => {
                        for key in ["start", "body", "next"] {
                            walk(&node[key], out);
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        walk(&render["passes"], &mut out);
        out
    }

    /// The tokens of GLSL: words and numbers, runs of operator characters, other
    /// punctuation one by one, and each `#` line whole. White space and comments
    /// (already gone from the file) separate tokens and are not kept.
    fn glsl_tokens(text: &str) -> Vec<String> {
        const OPERATORS: &str = "+-*/%<>=!&|^~?";
        let chars: Vec<char> = text.chars().collect();
        let mut out = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c.is_whitespace() {
                i += 1;
                continue;
            }
            let start = i;
            if c == '#' {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            } else if c.is_ascii_alphabetic() || c == '_' {
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
            } else if c.is_ascii_digit()
                || (c == '.' && chars.get(i + 1).is_some_and(|d| d.is_ascii_digit()))
            {
                let is_number = c.is_ascii_digit() || c == '.';
                while i < chars.len() {
                    let d = chars[i];
                    let exponent_sign =
                        is_number && (d == '+' || d == '-') && matches!(chars[i - 1], 'e' | 'E');
                    if d.is_ascii_alphanumeric() || d == '.' || exponent_sign {
                        i += 1;
                    } else {
                        break;
                    }
                }
            } else if OPERATORS.contains(c) {
                while i < chars.len() && OPERATORS.contains(chars[i]) {
                    i += 1;
                }
            } else {
                i += 1;
            }
            out.push(chars[start..i].iter().collect());
        }
        out
    }

    /// The top-level declarations of a token list: each `#` line, and each
    /// struct, function or variable up to its `;` or its closing brace.
    fn declarations(tokens: &[String]) -> Vec<&[String]> {
        let mut out = Vec::new();
        let mut start = 0;
        let mut depth = 0usize;
        let mut i = 0;
        while i < tokens.len() {
            let token = tokens[i].as_str();
            if token.starts_with('#') && depth == 0 {
                if start < i {
                    out.push(&tokens[start..i]);
                }
                out.push(&tokens[i..i + 1]);
                i += 1;
                start = i;
                continue;
            }
            match token {
                "{" => depth += 1,
                "}" => {
                    depth -= 1;
                    if depth == 0 {
                        let end = if tokens.get(i + 1).is_some_and(|t| t == ";") {
                            i + 2
                        } else {
                            i + 1
                        };
                        out.push(&tokens[start..end]);
                        i = end;
                        start = end;
                        continue;
                    }
                }
                ";" if depth == 0 => {
                    out.push(&tokens[start..=i]);
                    start = i + 1;
                }
                _ => {}
            }
            i += 1;
        }
        if start < tokens.len() {
            out.push(&tokens[start..]);
        }
        out
    }

    /// What a struct or function declaration names, `None` for other declarations.
    fn declared_name(declaration: &[String]) -> Option<&str> {
        if declaration.first().is_some_and(|t| t == "struct") {
            return declaration.get(1).map(String::as_str);
        }
        let open = declaration.iter().position(|t| t == "(")?;
        if !declaration.iter().any(|t| t == "{") || open == 0 {
            return None;
        }
        Some(declaration[open - 1].as_str())
    }

    /// Whether `declaration` matches `after` token for token, with each word
    /// renamed one to one: `names` maps the names so far, from `before` to `after`.
    fn matches(
        declaration: &[String],
        after: &[String],
        names: &HashMap<String, String>,
        reverse: &HashMap<String, String>,
    ) -> Option<HashMap<String, String>> {
        if declaration.len() != after.len() {
            return None;
        }
        let mut names = names.clone();
        let mut reverse = reverse.clone();
        for (before, now) in declaration.iter().zip(after) {
            if before != now {
                if !is_generated(before) {
                    return None;
                }
                if names.get(before).is_some_and(|x| x != now)
                    || reverse.get(now).is_some_and(|x| x != before)
                {
                    return None;
                }
                names.insert(before.clone(), now.clone());
                reverse.insert(now.clone(), before.clone());
            } else if names.get(before).is_some_and(|x| x != now) {
                return None;
            }
        }
        Some(names)
    }

    /// Checks one stage's minified GLSL against the text before minifying: its
    /// tokens are those before, renamed one to one where a name is generated, and
    /// a vertex stage may lack whole struct or function declarations the text had
    /// (not `main`). It must also parse as GLSL, which declares every name it uses.
    fn check_glsl(stage: Stage, before: &str, after: &str) {
        let before_tokens = glsl_tokens(before);
        let after_tokens = glsl_tokens(after);
        let before_groups = declarations(&before_tokens);
        let after_groups = declarations(&after_tokens);
        let mut names = HashMap::new();
        let mut reverse = HashMap::new();
        let mut next = 0;
        for group in &before_groups {
            if let Some(after_group) = after_groups.get(next)
                && let Some(matched) = matches(group, after_group, &names, &reverse)
            {
                for (b, a) in &matched {
                    reverse.insert(a.clone(), b.clone());
                }
                names = matched;
                next += 1;
                continue;
            }
            let dropped = declared_name(group);
            let droppable = matches!(stage, Stage::Vertex) && dropped.is_some_and(|n| n != "main");
            assert!(
                droppable,
                "a declaration of the minified stage differs from the text before minifying, \
                 and is not a vertex stage's unused struct or function: {:?}\n\
                 before:\n{before}\nafter, from the next declaration: {:?}\n{after}",
                group.join(" "),
                after_groups.get(next).map(|g| g.join(" "))
            );
        }
        assert_eq!(
            next,
            after_groups.len(),
            "the minified stage has more than the text had:\n{after}"
        );

        // Only a vertex stage is parsed: it must declare every name it uses. Naga's
        // GLSL reader takes desktop profiles, names the vertex index `gl_VertexIndex`,
        // and has `smooth` as its default, so the ES 3.00 header and those are swapped
        // or dropped for the parse alone.
        if matches!(stage, Stage::Vertex) {
            let desktop = after
                .replacen("#version 300 es", "#version 450", 1)
                .replace("gl_VertexID", "gl_VertexIndex")
                .replace("smooth out ", "out ");
            if let Err(errors) =
                Frontend::default().parse(&Options::from(ShaderStage::Vertex), &desktop)
            {
                panic!("the minified vertex stage doesn't parse:\n{errors}\n{after}");
            }
        }
    }
}
