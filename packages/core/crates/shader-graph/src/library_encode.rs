//! Writes the library's compact form (`library_format`) from its JSON files. `build.rs` runs it,
//! and a test checks what it writes reads back as the files.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::library_format::{
    self as format, ARRAY, EDGE, FALSE, FLOAT, INPUT, LINK, NEGATIVE, NODE, NULL, OBJECT, OUTPUT,
    REROUTE, STRING, TEXT, TRUE, TYPE, UINT, UUID,
};

/// One library file: its group's id and its JSON.
pub struct SourceFile<'a> {
    pub id: &'a str,
    pub value: &'a Value,
}

/// What a string of the table is.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Item {
    Text(String),
    Uuid([u8; 16]),
}

/// A name an id is made from.
#[derive(Clone, PartialEq, Eq)]
enum Derivation {
    Node(u64),
    Edge(u64),
    Keyed(u8, String),
    Branch(u8, u64, String),
}

/// A string as the files use it: the JSON text, and whether it is an id.
fn item_of(text: &str) -> Item {
    uuid_bytes(text).map_or_else(|| Item::Text(text.to_owned()), Item::Uuid)
}

/// The strings of `value`, counting each use, except the values `skipped` leaves out. Object
/// keys are counted as well.
fn count_strings(
    value: &Value,
    skipped: &HashMap<String, Derivation>,
    counts: &mut HashMap<String, usize>,
) {
    match value {
        Value::String(text) if skipped.contains_key(text) => {}
        Value::String(text) => *counts.entry(text.clone()).or_default() += 1,
        Value::Array(items) => items
            .iter()
            .for_each(|item| count_strings(item, skipped, counts)),
        Value::Object(map) => {
            for (key, item) in map {
                *counts.entry(key.clone()).or_default() += 1;
                count_strings(item, skipped, counts);
            }
        }
        _ => {}
    }
}

/// The ids of `file` that the group builder makes from a name, by that name.
fn derivations(file: &SourceFile) -> HashMap<String, Derivation> {
    let mut texts: HashMap<String, usize> = HashMap::new();
    count_strings(file.value, &HashMap::new(), &mut texts);
    let group = file.id;
    let list = |pointer: &str| {
        file.value
            .pointer(pointer)
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
    };
    let (nodes, edges) = (list("/definition/nodes"), list("/definition/edges"));
    let bound = (nodes.len().max(edges.len()) * 4 + 64) as u64;
    let mut found: HashMap<String, Derivation> = HashMap::new();
    let mut node_number: HashMap<String, u64> = HashMap::new();
    for n in 0..bound {
        let id = text_of(&format::stable_id(&format::node_key(group, n)));
        node_number.insert(id.clone(), n);
        found.insert(id, Derivation::Node(n));
        found.insert(
            text_of(&format::stable_id(&format::edge_key(group, n))),
            Derivation::Edge(n),
        );
    }
    for text in texts.keys().filter(|text| uuid_bytes(text).is_none()) {
        for tag in [INPUT, OUTPUT, TYPE] {
            let key = format::keyed_key(group, tag, text).expect("a keyed tag");
            found.insert(
                text_of(&format::stable_id(&key)),
                Derivation::Keyed(tag, text.clone()),
            );
        }
    }
    // A link out of a node's handle that branches goes through a reroute made for the pair.
    let mut pairs: HashSet<(&str, &str)> = HashSet::new();
    for edge in edges {
        if let (Some(source), Some(handle)) = (
            edge.get("source").and_then(Value::as_str),
            edge.get("sourceHandle").and_then(Value::as_str),
        ) {
            pairs.insert((source, handle));
        }
    }
    for (source, handle) in pairs {
        let Some(&n) = node_number.get(source) else {
            continue;
        };
        for tag in [REROUTE, LINK] {
            let key = format::branch_key(group, tag, source, handle).expect("a branch tag");
            found.insert(
                text_of(&format::stable_id(&key)),
                Derivation::Branch(tag, n, handle.to_owned()),
            );
        }
    }
    found
}

struct Table {
    index: HashMap<Item, u64>,
}

/// The compact form of `files`.
pub fn encode(files: &[SourceFile]) -> Vec<u8> {
    let derived: Vec<HashMap<String, Derivation>> = files.iter().map(derivations).collect();
    // How often the table's strings are used outside the ids derived from names.
    let mut uses: HashMap<Item, usize> = HashMap::new();
    for (file, derived) in files.iter().zip(&derived) {
        let mut counts: HashMap<String, usize> = HashMap::new();
        count_strings(file.value, derived, &mut counts);
        *counts.entry(file.id.to_owned()).or_default() += 1;
        for derivation in derived.values() {
            if let Derivation::Keyed(_, key) | Derivation::Branch(_, _, key) = derivation {
                *uses.entry(item_of(key)).or_default() += 1;
            }
        }
        for (text, count) in counts {
            *uses.entry(item_of(&text)).or_default() += count;
        }
    }
    let mut ordered: Vec<(Item, usize)> = uses.into_iter().collect();
    ordered.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| key_of(&a.0).cmp(&key_of(&b.0))));
    let table = Table {
        index: ordered
            .iter()
            .enumerate()
            .map(|(at, (item, _))| (item.clone(), at as u64))
            .collect(),
    };

    let mut out = Vec::new();
    write_varint(&mut out, ordered.len() as u64);
    for (item, _) in &ordered {
        match item {
            Item::Text(text) => {
                out.push(TEXT);
                write_varint(&mut out, text.len() as u64);
                out.extend_from_slice(text.as_bytes());
            }
            Item::Uuid(bytes) => {
                out.push(UUID);
                out.extend_from_slice(bytes);
            }
        }
    }
    write_varint(&mut out, files.len() as u64);
    for (file, derived) in files.iter().zip(&derived) {
        write_varint(&mut out, table.index[&Item::Text(file.id.to_owned())]);
        let mut writer = Writer {
            table: &table,
            derived,
            last_node: -1,
            last_edge: -1,
        };
        // The header: the file's object without its definition.
        let Value::Object(map) = file.value else {
            panic!("a library file is an object");
        };
        let header = || map.iter().filter(|(key, _)| key.as_str() != DEFINITION);
        out.push(OBJECT);
        write_varint(&mut out, header().count() as u64);
        for (key, item) in header() {
            write_varint(&mut out, table.index[&item_of(key)]);
            writer.write(&mut out, item);
        }
        // A definition is read on its own, from the id's group, so the header holds no
        // node or edge of its own.
        assert!(
            writer.last_node == -1 && writer.last_edge == -1,
            "a library header holds no node or edge id"
        );
        let definition_value = map
            .get(DEFINITION)
            .expect("a library file has a definition");
        let mut definition = Vec::new();
        writer.write(&mut definition, definition_value);
        write_varint(&mut out, definition.len() as u64);
        out.extend_from_slice(&definition);
    }
    out
}

/// The key of a library file's definition, which is stored apart from its header.
pub const DEFINITION: &str = "definition";

/// An order for items of equal use that doesn't depend on the hash map's.
fn key_of(item: &Item) -> String {
    match item {
        Item::Text(text) => format!("0{text}"),
        Item::Uuid(bytes) => format!("1{bytes:?}"),
    }
}

struct Writer<'a> {
    table: &'a Table,
    derived: &'a HashMap<String, Derivation>,
    last_node: i64,
    last_edge: i64,
}

fn text_of(id: &[u8; 36]) -> String {
    String::from_utf8_lossy(id).into_owned()
}

fn zigzag(n: i64) -> u64 {
    ((n << 1) ^ (n >> 63)) as u64
}

impl Writer<'_> {
    fn string_index(&self, text: &str) -> u64 {
        self.table.index[&item_of(text)]
    }

    fn write(&mut self, out: &mut Vec<u8>, value: &Value) {
        match value {
            Value::Null => out.push(NULL),
            Value::Bool(false) => out.push(FALSE),
            Value::Bool(true) => out.push(TRUE),
            Value::Number(number) => {
                if let Some(n) = number.as_u64() {
                    out.push(UINT);
                    write_varint(out, n);
                } else if let Some(n) = number.as_i64() {
                    out.push(NEGATIVE);
                    write_varint(out, !(n as u64));
                } else {
                    let f = number
                        .as_f64()
                        .expect("a JSON number that is no integer is a float");
                    out.push(FLOAT);
                    out.extend_from_slice(&f.to_le_bytes());
                }
            }
            Value::String(text) => match self.derived.get(text) {
                Some(Derivation::Node(n)) => {
                    out.push(NODE);
                    write_varint(out, zigzag(*n as i64 - (self.last_node + 1)));
                    self.last_node = *n as i64;
                }
                Some(Derivation::Edge(n)) => {
                    out.push(EDGE);
                    write_varint(out, zigzag(*n as i64 - (self.last_edge + 1)));
                    self.last_edge = *n as i64;
                }
                Some(Derivation::Keyed(tag, key)) => {
                    out.push(*tag);
                    write_varint(out, self.string_index(key));
                }
                Some(Derivation::Branch(tag, n, handle)) => {
                    out.push(*tag);
                    write_varint(out, *n);
                    write_varint(out, self.string_index(handle));
                }
                None => {
                    out.push(STRING);
                    write_varint(out, self.string_index(text));
                }
            },
            Value::Array(items) => {
                out.push(ARRAY);
                write_varint(out, items.len() as u64);
                for item in items {
                    self.write(out, item);
                }
            }
            Value::Object(map) => {
                out.push(OBJECT);
                write_varint(out, map.len() as u64);
                for (key, item) in map {
                    write_varint(out, self.string_index(key));
                    self.write(out, item);
                }
            }
        }
    }
}

/// The 16 bytes of `text`, if it is a UUID as `uuid::Uuid` writes them: lowercase, with its hyphens.
fn uuid_bytes(text: &str) -> Option<[u8; 16]> {
    let bytes = text.as_bytes();
    if bytes.len() != 36 {
        return None;
    }
    let mut out = [0u8; 16];
    let mut at = 0;
    let mut i = 0;
    while i < 36 {
        if matches!(i, 8 | 13 | 18 | 23) {
            if bytes[i] != b'-' {
                return None;
            }
            i += 1;
            continue;
        }
        let (high, low) = (nibble(bytes[i])?, nibble(*bytes.get(i + 1)?)?);
        out[at] = high << 4 | low;
        at += 1;
        i += 2;
    }
    Some(out)
}

fn nibble(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    }
}

fn write_varint(out: &mut Vec<u8>, mut n: u64) {
    while n >= 0x80 {
        out.push((n & 0x7f) as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}
