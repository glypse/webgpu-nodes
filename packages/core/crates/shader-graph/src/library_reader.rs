//! Reads the library's compact form (`library_format`): a serde deserializer over the bytes, so
//! the files become their typed structs without the JSON text or a tree of values in between.

use serde::de::value::{BorrowedStrDeserializer, Error, StrDeserializer};
use serde::de::{
    self, DeserializeSeed, EnumAccess, IntoDeserializer, MapAccess, SeqAccess, VariantAccess,
    Visitor,
};
use serde::forward_to_deserialize_any;

use std::ops::Range;

use rustc_hash::FxHashMap;

use crate::library_format::{
    self as format, ARRAY, EDGE, FALSE, FLOAT, INPUT, LINK, NEGATIVE, NODE, NULL, OBJECT, OUTPUT,
    REROUTE, STRING, TEXT, TRUE, TYPE, UINT, UUID,
};

/// A string of the table: text from the bytes, or an id, written out.
#[derive(Clone, Copy, Debug)]
enum Entry<'de> {
    Text(&'de str),
    Id([u8; 36]),
}

/// The strings the files share.
#[derive(Clone, Debug)]
pub struct Table<'de> {
    entries: Vec<Entry<'de>>,
}

/// The headers of a library, each with the range of its definition.
pub type Headers<H> = Vec<(H, Range<usize>)>;

/// Every file's header, as `H`, with the range of its definition in `bytes`: each file is its
/// group's id, its header object, the length of its definition in bytes, and the definition.
/// A definition is read on its own by `read_definition`.
pub fn read_headers<H: de::Deserialize<'static>>(
    bytes: &'static [u8],
) -> Result<(Table<'static>, Headers<H>), Error> {
    let mut cursor = Cursor { data: bytes, at: 0 };
    let table = read_table(&mut cursor)?;
    let count = cursor.varint()?;
    let files = {
        let mut reader = Reader {
            table: &table,
            cursor,
            file: FileIds::default(),
        };
        let mut files = Vec::with_capacity(usize::try_from(count).unwrap_or(0));
        for _ in 0..count {
            let Entry::Text(group) = reader.entry()? else {
                return Err(de::Error::custom("a group's id isn't text"));
            };
            reader.file = FileIds::of(group);
            let header = H::deserialize(&mut reader)?;
            let length = reader.length()?;
            let start = reader.cursor.at;
            reader.cursor.take(length)?;
            files.push((header, start..start + length));
        }
        files
    };
    Ok((table, files))
}

/// The definition of the group `group` at `range` of `bytes`, as `read_headers` gives it.
pub fn read_definition<T: de::Deserialize<'static>>(
    table: &Table<'static>,
    group: &str,
    bytes: &'static [u8],
    range: Range<usize>,
) -> Result<T, Error> {
    let data = bytes
        .get(range)
        .ok_or_else(|| de::Error::custom("the library ends early"))?;
    let mut reader = Reader {
        table,
        cursor: Cursor { data, at: 0 },
        file: FileIds::of(group),
    };
    T::deserialize(&mut reader)
}

struct Cursor<'de> {
    data: &'de [u8],
    at: usize,
}

impl<'de> Cursor<'de> {
    fn byte(&mut self) -> Result<u8, Error> {
        let byte = *self
            .data
            .get(self.at)
            .ok_or_else(|| de::Error::custom("the library ends early"))?;
        self.at += 1;
        Ok(byte)
    }

    fn peek(&self) -> Option<u8> {
        self.data.get(self.at).copied()
    }

    fn varint(&mut self) -> Result<u64, Error> {
        let mut n = 0u64;
        let mut shift = 0;
        loop {
            let byte = self.byte()?;
            n |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Ok(n);
            }
            shift += 7;
            if shift > 63 {
                return Err(de::Error::custom("a number of the library is too large"));
            }
        }
    }

    fn take(&mut self, len: usize) -> Result<&'de [u8], Error> {
        let end = self
            .at
            .checked_add(len)
            .filter(|end| *end <= self.data.len())
            .ok_or_else(|| de::Error::custom("the library ends early"))?;
        let bytes = &self.data[self.at..end];
        self.at = end;
        Ok(bytes)
    }
}

fn read_table<'de>(cursor: &mut Cursor<'de>) -> Result<Table<'de>, Error> {
    let count = usize::try_from(cursor.varint()?).map_err(de::Error::custom)?;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        entries.push(match cursor.byte()? {
            TEXT => {
                let len = usize::try_from(cursor.varint()?).map_err(de::Error::custom)?;
                Entry::Text(std::str::from_utf8(cursor.take(len)?).map_err(de::Error::custom)?)
            }
            UUID => {
                let mut bytes = [0u8; 16];
                bytes.copy_from_slice(cursor.take(16)?);
                Entry::Id(format::uuid_text(&bytes))
            }
            other => return Err(de::Error::custom(format!("unknown string kind {other}"))),
        });
    }
    Ok(Table { entries })
}

/// The ids of the group being read that are made from names, kept as they are made.
#[derive(Default)]
struct FileIds {
    group: String,
    last_node: i64,
    last_edge: i64,
    nodes: Vec<Option<[u8; 36]>>,
    edges: Vec<Option<[u8; 36]>>,
    named: FxHashMap<(u8, u64, u64), [u8; 36]>,
}

impl FileIds {
    fn of(group: &str) -> Self {
        Self {
            group: group.to_owned(),
            last_node: -1,
            last_edge: -1,
            ..Self::default()
        }
    }

    fn node(&mut self, n: u64) -> Result<[u8; 36], Error> {
        let at = usize::try_from(n).map_err(de::Error::custom)?;
        if self.nodes.len() <= at {
            self.nodes.resize(at + 1, None);
        }
        if let Some(id) = self.nodes[at] {
            return Ok(id);
        }
        let id = format::stable_id(&format::node_key(&self.group, n));
        self.nodes[at] = Some(id);
        Ok(id)
    }

    fn edge(&mut self, n: u64) -> Result<[u8; 36], Error> {
        let at = usize::try_from(n).map_err(de::Error::custom)?;
        if self.edges.len() <= at {
            self.edges.resize(at + 1, None);
        }
        if let Some(id) = self.edges[at] {
            return Ok(id);
        }
        let id = format::stable_id(&format::edge_key(&self.group, n));
        self.edges[at] = Some(id);
        Ok(id)
    }
}

struct Reader<'t, 'de> {
    table: &'t Table<'de>,
    cursor: Cursor<'de>,
    file: FileIds,
}

impl<'t, 'de> Reader<'t, 'de> {
    fn entry(&mut self) -> Result<Entry<'de>, Error> {
        let index = usize::try_from(self.cursor.varint()?).map_err(de::Error::custom)?;
        self.table
            .entries
            .get(index)
            .copied()
            .ok_or_else(|| de::Error::custom("a string of the library is missing"))
    }

    /// The string at `index` of the table.
    fn text(&self, index: u64) -> Result<std::borrow::Cow<'de, str>, Error> {
        match usize::try_from(index)
            .ok()
            .and_then(|i| self.table.entries.get(i))
        {
            Some(Entry::Text(text)) => Ok((*text).into()),
            Some(Entry::Id(id)) => Ok(id_str(id).to_owned().into()),
            None => Err(de::Error::custom("a string of the library is missing")),
        }
    }

    /// The id the group builder makes of a handle's key, or of the branch out of a node's handle.
    fn named(&mut self, tag: u8, key: u64, node: u64) -> Result<[u8; 36], Error> {
        if let Some(id) = self.file.named.get(&(tag, key, node)) {
            return Ok(*id);
        }
        let name = if matches!(tag, REROUTE | LINK) {
            let source = self.file.node(node)?;
            format::branch_key(&self.file.group, tag, id_str(&source), &self.text(key)?)
        } else {
            format::keyed_key(&self.file.group, tag, &self.text(key)?)
        }
        .ok_or_else(|| de::Error::custom("an unknown kind of id"))?;
        let id = format::stable_id(&name);
        self.file.named.insert((tag, key, node), id);
        Ok(id)
    }

    fn length(&mut self) -> Result<usize, Error> {
        usize::try_from(self.cursor.varint()?).map_err(de::Error::custom)
    }

    /// Steps over the value that follows.
    fn skip(&mut self) -> Result<(), Error> {
        match self.cursor.byte()? {
            NULL | FALSE | TRUE => {}
            UINT | NEGATIVE | STRING | NODE | EDGE | INPUT | OUTPUT | TYPE => {
                self.cursor.varint()?;
            }
            REROUTE | LINK => {
                self.cursor.varint()?;
                self.cursor.varint()?;
            }
            FLOAT => {
                self.cursor.take(8)?;
            }
            ARRAY => {
                for _ in 0..self.length()? {
                    self.skip()?;
                }
            }
            OBJECT => {
                for _ in 0..self.length()? {
                    self.cursor.varint()?;
                    self.skip()?;
                }
            }
            other => return Err(de::Error::custom(format!("unknown value kind {other}"))),
        }
        Ok(())
    }
}

fn unzigzag(n: u64) -> i64 {
    (n >> 1) as i64 ^ -((n & 1) as i64)
}

fn visit_entry<'de, V: Visitor<'de>>(entry: &Entry<'de>, visitor: V) -> Result<V::Value, Error> {
    match entry {
        Entry::Text(text) => visitor.visit_borrowed_str(text),
        Entry::Id(id) => visitor.visit_str(id_str(id)),
    }
}

fn id_str(id: &[u8; 36]) -> &str {
    // Written from hex digits and hyphens.
    std::str::from_utf8(id).unwrap_or_default()
}

fn key_seed<'de, T: DeserializeSeed<'de>>(entry: &Entry<'de>, seed: T) -> Result<T::Value, Error> {
    match entry {
        Entry::Text(text) => seed.deserialize(BorrowedStrDeserializer::<Error>::new(text)),
        Entry::Id(id) => seed.deserialize(StrDeserializer::<Error>::new(id_str(id))),
    }
}

impl<'de, 'r, 't> de::Deserializer<'de> for &'r mut Reader<'t, 'de> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.cursor.byte()? {
            NULL => visitor.visit_unit(),
            FALSE => visitor.visit_bool(false),
            TRUE => visitor.visit_bool(true),
            UINT => visitor.visit_u64(self.cursor.varint()?),
            NEGATIVE => visitor.visit_i64(!self.cursor.varint()? as i64),
            FLOAT => {
                let mut bytes = [0u8; 8];
                bytes.copy_from_slice(self.cursor.take(8)?);
                visitor.visit_f64(f64::from_le_bytes(bytes))
            }
            STRING => {
                let entry = self.entry()?;
                visit_entry(&entry, visitor)
            }
            NODE => {
                let step = unzigzag(self.cursor.varint()?);
                let n = self.file.last_node + 1 + step;
                self.file.last_node = n;
                let id = self
                    .file
                    .node(u64::try_from(n).map_err(de::Error::custom)?)?;
                visitor.visit_str(id_str(&id))
            }
            EDGE => {
                let step = unzigzag(self.cursor.varint()?);
                let n = self.file.last_edge + 1 + step;
                self.file.last_edge = n;
                let id = self
                    .file
                    .edge(u64::try_from(n).map_err(de::Error::custom)?)?;
                visitor.visit_str(id_str(&id))
            }
            tag @ (INPUT | OUTPUT | TYPE) => {
                let key = self.cursor.varint()?;
                let id = self.named(tag, key, 0)?;
                visitor.visit_str(id_str(&id))
            }
            tag @ (REROUTE | LINK) => {
                let node = self.cursor.varint()?;
                let handle = self.cursor.varint()?;
                let id = self.named(tag, handle, node)?;
                visitor.visit_str(id_str(&id))
            }
            ARRAY => {
                let remaining = self.length()?;
                let mut access = Sequence {
                    reader: self,
                    remaining,
                };
                let value = visitor.visit_seq(&mut access)?;
                access.finish()?;
                Ok(value)
            }
            OBJECT => {
                let remaining = self.length()?;
                let mut access = Fields {
                    reader: self,
                    remaining,
                };
                let value = visitor.visit_map(&mut access)?;
                access.finish()?;
                Ok(value)
            }
            other => Err(de::Error::custom(format!("unknown value kind {other}"))),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        if self.cursor.peek() == Some(NULL) {
            self.cursor.byte()?;
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        match self.cursor.byte()? {
            STRING => {
                let entry = self.entry()?;
                match entry {
                    Entry::Text(text) => {
                        visitor.visit_enum(BorrowedStrDeserializer::<Error>::new(text))
                    }
                    Entry::Id(id) => visitor.visit_enum(id_str(&id).into_deserializer()),
                }
            }
            OBJECT => {
                if self.length()? != 1 {
                    return Err(de::Error::custom("an enum is an object of one variant"));
                }
                let variant = self.entry()?;
                visitor.visit_enum(Variant {
                    reader: self,
                    variant,
                })
            }
            _ => Err(de::Error::custom("an enum is a string or an object")),
        }
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.skip()?;
        visitor.visit_unit()
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
        unit unit_struct seq tuple tuple_struct map struct identifier
    }
}

struct Sequence<'r, 't, 'de> {
    reader: &'r mut Reader<'t, 'de>,
    remaining: usize,
}

impl Sequence<'_, '_, '_> {
    /// Steps over what the visitor left.
    fn finish(&mut self) -> Result<(), Error> {
        while self.remaining > 0 {
            self.remaining -= 1;
            self.reader.skip()?;
        }
        Ok(())
    }
}

impl<'de> SeqAccess<'de> for &mut Sequence<'_, '_, 'de> {
    type Error = Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Error> {
        if self.remaining == 0 {
            return Ok(None);
        }
        self.remaining -= 1;
        seed.deserialize(&mut *self.reader).map(Some)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.remaining.min(1 << 16))
    }
}

struct Fields<'r, 't, 'de> {
    reader: &'r mut Reader<'t, 'de>,
    remaining: usize,
}

impl Fields<'_, '_, '_> {
    fn finish(&mut self) -> Result<(), Error> {
        while self.remaining > 0 {
            self.remaining -= 1;
            self.reader.cursor.varint()?;
            self.reader.skip()?;
        }
        Ok(())
    }
}

impl<'de> MapAccess<'de> for &mut Fields<'_, '_, 'de> {
    type Error = Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Error> {
        if self.remaining == 0 {
            return Ok(None);
        }
        self.remaining -= 1;
        let entry = self.reader.entry()?;
        key_seed(&entry, seed).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Error> {
        seed.deserialize(&mut *self.reader)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.remaining.min(1 << 16))
    }
}

struct Variant<'r, 't, 'de> {
    reader: &'r mut Reader<'t, 'de>,
    variant: Entry<'de>,
}

impl<'de, 'r, 't> EnumAccess<'de> for Variant<'r, 't, 'de> {
    type Error = Error;
    type Variant = Self;

    fn variant_seed<V: DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, Self), Error> {
        let value = key_seed(&self.variant, seed)?;
        Ok((value, self))
    }
}

impl<'de> VariantAccess<'de> for Variant<'_, '_, 'de> {
    type Error = Error;

    fn unit_variant(self) -> Result<(), Error> {
        self.reader.skip()
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, Error> {
        seed.deserialize(self.reader)
    }

    fn tuple_variant<V: Visitor<'de>>(self, _len: usize, visitor: V) -> Result<V::Value, Error> {
        de::Deserializer::deserialize_any(self.reader, visitor)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        de::Deserializer::deserialize_any(self.reader, visitor)
    }
}
