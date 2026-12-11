//! `project.bin`, the data file of an export: the player's plan, its shaders and
//! layouts, and the export's metadata, in one file. The export writes it and the
//! player reads it, so the layout is defined here and nowhere else.
//!
//! Layout, little-endian: the magic `WGNX`; the format's major and minor version
//! as `u16`s; the section count as a `u32`; then per section its four-byte tag and
//! its offset and length as `u32`s, offsets counted from the file's first byte.
//! A reader refuses a newer major version. Within a major version a newer minor
//! version only adds sections, which older readers skip.

pub const MAGIC: [u8; 4] = *b"WGNX";
pub const MAJOR: u16 = 1;
pub const MINOR: u16 = 0;

/// The player's plan and frame program, postcard-encoded as `(Plan, Program)`.
pub const PLAN: [u8; 4] = *b"plan";
/// The render plan's resources, passes and uniforms as JSON: the shaders and their layouts.
pub const RENDER: [u8; 4] = *b"rndr";
/// The export's props, renderers, assets and timing, as JSON.
pub const META: [u8; 4] = *b"meta";

const HEADER: usize = 12;
const ENTRY: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileError {
    /// The bytes are not a project file, or end before their table or a section.
    Malformed,
    /// The file is of a newer major version than this reader supports.
    NewerMajor { found: u16, supported: u16 },
}

/// The file holding `sections`, each a tag and its bytes, in the order given.
pub fn write(sections: &[([u8; 4], &[u8])]) -> Vec<u8> {
    let table_end = HEADER + ENTRY * sections.len();
    let mut out = Vec::with_capacity(table_end + sections.iter().map(|s| s.1.len()).sum::<usize>());
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&MAJOR.to_le_bytes());
    out.extend_from_slice(&MINOR.to_le_bytes());
    out.extend_from_slice(&(sections.len() as u32).to_le_bytes());
    let mut offset = table_end;
    for (tag, bytes) in sections {
        out.extend_from_slice(tag);
        out.extend_from_slice(&(offset as u32).to_le_bytes());
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        offset += bytes.len();
    }
    for (_, bytes) in sections {
        out.extend_from_slice(bytes);
    }
    out
}

/// A project file read: its sections, by tag.
#[derive(Debug)]
pub struct File<'a> {
    sections: Vec<([u8; 4], &'a [u8])>,
}

impl<'a> File<'a> {
    pub fn read(bytes: &'a [u8]) -> Result<Self, FileError> {
        let header = bytes.get(..HEADER).ok_or(FileError::Malformed)?;
        if header[..4] != MAGIC {
            return Err(FileError::Malformed);
        }
        let major = u16::from_le_bytes([header[4], header[5]]);
        if major > MAJOR {
            return Err(FileError::NewerMajor {
                found: major,
                supported: MAJOR,
            });
        }
        let count = u32::from_le_bytes([header[8], header[9], header[10], header[11]]) as usize;
        let table = bytes
            .get(HEADER..HEADER + ENTRY * count)
            .ok_or(FileError::Malformed)?;
        let mut sections = Vec::with_capacity(count);
        for entry in table.as_chunks::<ENTRY>().0 {
            let tag = [entry[0], entry[1], entry[2], entry[3]];
            let offset = u32_at(entry, 4) as usize;
            let length = u32_at(entry, 8) as usize;
            let body = bytes
                .get(offset..offset + length)
                .ok_or(FileError::Malformed)?;
            sections.push((tag, body));
        }
        Ok(File { sections })
    }

    /// The bytes of the section tagged `tag`, if the file has one.
    pub fn section(&self, tag: [u8; 4]) -> Option<&'a [u8]> {
        self.sections
            .iter()
            .find(|(t, _)| *t == tag)
            .map(|(_, bytes)| *bytes)
    }
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_round_trip_by_tag() {
        let bytes = write(&[(PLAN, b"plan bytes"), (META, b"{}")]);
        let file = File::read(&bytes).expect("reads");
        assert_eq!(file.section(PLAN), Some(&b"plan bytes"[..]));
        assert_eq!(file.section(META), Some(&b"{}"[..]));
        assert_eq!(file.section(RENDER), None);
    }

    #[test]
    fn a_newer_major_version_is_refused() {
        let mut bytes = write(&[(PLAN, b"x")]);
        bytes[4..6].copy_from_slice(&(MAJOR + 1).to_le_bytes());
        assert_eq!(
            File::read(&bytes).unwrap_err(),
            FileError::NewerMajor {
                found: MAJOR + 1,
                supported: MAJOR,
            }
        );
    }

    #[test]
    fn a_newer_minor_version_reads_with_its_sections() {
        let mut bytes = write(&[(PLAN, b"x")]);
        bytes[6..8].copy_from_slice(&(MINOR + 1).to_le_bytes());
        assert_eq!(File::read(&bytes).unwrap().section(PLAN), Some(&b"x"[..]));
    }

    #[test]
    fn bytes_that_are_not_a_file_are_malformed() {
        assert_eq!(File::read(b"nope").unwrap_err(), FileError::Malformed);
        let mut bytes = write(&[(PLAN, b"x")]);
        bytes[0] = b'Z';
        assert_eq!(File::read(&bytes).unwrap_err(), FileError::Malformed);
        let cut = write(&[(PLAN, b"0123456789")]);
        assert_eq!(
            File::read(&cut[..cut.len() - 1]).unwrap_err(),
            FileError::Malformed
        );
    }
}
