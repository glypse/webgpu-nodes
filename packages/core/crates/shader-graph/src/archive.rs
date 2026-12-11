//! A zip of files by relative path: the export's download, and any other
//! archive the editor hands over. Entries are deflated.

use std::collections::BTreeSet;
use std::io::{Cursor, Write as _};

use thiserror::Error;
use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ArchiveError {
    #[error("\"{0}\" isn't a relative path inside the archive.")]
    BadPath(String),
    #[error("\"{0}\" is in the archive twice.")]
    Duplicate(String),
    #[error("The archive can't be written: {0}")]
    Write(String),
}

/// Whether `path` is a relative path of `/`-separated segments, none empty, `.` or `..`.
fn is_relative_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\\')
        && path
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

/// A zip holding `files`, each at its path, in the order given.
pub fn pack<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a [u8])>,
) -> Result<Vec<u8>, ArchiveError> {
    let write = |e: zip::result::ZipError| ArchiveError::Write(e.to_string());
    let io = |e: std::io::Error| ArchiveError::Write(e.to_string());
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut seen = BTreeSet::new();
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (path, data) in files {
        if !is_relative_path(path) {
            return Err(ArchiveError::BadPath(path.to_owned()));
        }
        if !seen.insert(path) {
            return Err(ArchiveError::Duplicate(path.to_owned()));
        }
        writer.start_file(path, options).map_err(write)?;
        writer.write_all(data).map_err(io)?;
    }
    Ok(writer.finish().map_err(write)?.into_inner())
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;

    use super::*;

    /// The entries of a zip, by name, with their contents.
    fn entries(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).expect("reads");
        (0..archive.len())
            .map(|index| {
                let mut entry = archive.by_index(index).expect("entry");
                let mut data = Vec::new();
                entry.read_to_end(&mut data).expect("inflates");
                (entry.name().expect("a UTF-8 name").into_owned(), data)
            })
            .collect()
    }

    #[test]
    fn round_trips_every_file_at_its_path_in_order() {
        let text = "export default {};\n".repeat(200);
        let bytes = pack([
            ("my-shader.ts", text.as_bytes()),
            ("assets/a1.png", &[0u8, 255, 7][..]),
            ("player/js/element.js", &[][..]),
        ])
        .expect("packs");
        assert_eq!(
            entries(&bytes),
            vec![
                ("my-shader.ts".to_owned(), text.into_bytes()),
                ("assets/a1.png".to_owned(), vec![0, 255, 7]),
                ("player/js/element.js".to_owned(), Vec::new()),
            ]
        );
    }

    #[test]
    fn deflates_its_entries() {
        let text = "a".repeat(10_000);
        let bytes = pack([("a.txt", text.as_bytes())]).expect("packs");
        assert!(bytes.len() < 1_000, "{} bytes", bytes.len());
    }

    #[test]
    fn packs_an_empty_archive() {
        let bytes = pack([]).expect("packs");
        assert!(entries(&bytes).is_empty());
    }

    #[test]
    fn refuses_paths_that_escape_or_are_not_relative() {
        for path in [
            "/etc/x", "../x", "a/../x", "a//b", "a/./b", "", "a\\b", "a/",
        ] {
            assert_eq!(
                pack([(path, &[0u8][..])]),
                Err(ArchiveError::BadPath(path.to_owned())),
                "{path:?}"
            );
        }
    }

    #[test]
    fn refuses_a_path_given_twice() {
        assert_eq!(
            pack([
                ("a.ts", &[1u8][..]),
                ("b.ts", &[2u8][..]),
                ("a.ts", &[3u8][..])
            ]),
            Err(ArchiveError::Duplicate("a.ts".to_owned()))
        );
    }
}
