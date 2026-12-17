//! Positions in a text. The core counts lines and columns from 1, and columns in
//! Unicode scalar values. Transports convert: LSP and the editor count UTF-16 code
//! units, so `to_utf16` and `from_utf16` map between the two.

use crate::ast::{Pos, Span};

/// Byte offsets of each line's start, and the UTF-16 offset of each, for converting
/// positions to offsets and back.
pub struct LineIndex<'a> {
    text: &'a str,
    starts: Vec<usize>,
    utf16_starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    pub fn new(text: &'a str) -> Self {
        let mut starts = vec![0];
        let mut utf16_starts = vec![0];
        let mut units = 0;
        for (i, ch) in text.char_indices() {
            units += ch.len_utf16();
            if ch == '\n' {
                starts.push(i + 1);
                utf16_starts.push(units);
            }
        }
        Self {
            text,
            starts,
            utf16_starts,
        }
    }

    pub fn text(&self) -> &'a str {
        self.text
    }

    /// The byte offset of `pos`. A column past its line's end is the line's end, and
    /// a line past the text is the text's end.
    pub fn offset(&self, pos: Pos) -> usize {
        let line = (pos.line.max(1) as usize - 1).min(self.starts.len() - 1);
        let start = self.starts[line];
        let end = self.line_end(line);
        let skip = pos.column.max(1) as usize - 1;
        self.text[start..end]
            .char_indices()
            .nth(skip)
            .map_or(end, |(i, _)| start + i)
    }

    /// The position of a byte offset, which is snapped back to a character boundary.
    pub fn pos(&self, offset: usize) -> Pos {
        let mut offset = offset.min(self.text.len());
        while !self.text.is_char_boundary(offset) {
            offset -= 1;
        }
        let line = match self.starts.binary_search(&offset) {
            Ok(line) => line,
            Err(next) => next - 1,
        };
        let column = self.text[self.starts[line]..offset].chars().count() + 1;
        Pos {
            line: line as u32 + 1,
            column: column as u32,
        }
    }

    pub fn span(&self, start: usize, end: usize) -> Span {
        Span {
            start: self.pos(start),
            end: self.pos(end),
        }
    }

    /// The position after the last character of `pos`'s line, before its newline.
    pub fn line_end_pos(&self, line: u32) -> Pos {
        let index = (line.max(1) as usize - 1).min(self.starts.len() - 1);
        self.pos(self.line_end(index))
    }

    /// The first byte of a line after the text's end is the text's length.
    fn line_end(&self, line: usize) -> usize {
        match self.starts.get(line + 1) {
            Some(next) => next - 1,
            None => self.text.len(),
        }
    }

    /// The offset of `pos` counted in UTF-16 code units from the text's start, as
    /// editors that index a document by code unit (CodeMirror, JavaScript strings) do.
    pub fn utf16_offset(&self, pos: Pos) -> usize {
        let (line, units) = self.to_utf16(pos);
        self.utf16_starts[line as usize] + units as usize
    }

    /// The zero-based LSP line and UTF-16 column of `pos`.
    pub fn to_utf16(&self, pos: Pos) -> (u32, u32) {
        let offset = self.offset(pos);
        let line = pos.line.max(1) - 1;
        let start = self.starts[(line as usize).min(self.starts.len() - 1)];
        let units = self.text[start..offset].encode_utf16().count();
        (line, units as u32)
    }

    /// The position of a zero-based line and UTF-16 column. A column inside a surrogate
    /// pair rounds down to the character's start.
    pub fn from_utf16(&self, line: u32, units: u32) -> Pos {
        let line = (line as usize).min(self.starts.len() - 1);
        let start = self.starts[line];
        let end = self.line_end(line);
        let mut seen = 0u32;
        let mut column = 1u32;
        for ch in self.text[start..end].chars() {
            if seen + ch.len_utf16() as u32 > units {
                break;
            }
            seen += ch.len_utf16() as u32;
            column += 1;
        }
        Pos {
            line: line as u32 + 1,
            column,
        }
    }
}

/// Whether `pos` lies in `span`: from its start up to its end.
pub fn contains(span: Span, pos: Pos) -> bool {
    span.start <= pos && pos < span.end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_count_characters_and_lsp_counts_utf16() {
        // "σ" is one character, one unit; "😀" is one character, two units.
        let text = "let σ = 😀 + 1\n";
        let index = LineIndex::new(text);
        let plus = index.pos(text.find('+').unwrap());
        assert_eq!(plus.column, 11);
        assert_eq!(index.to_utf16(plus), (0, 11));
        assert_eq!(index.from_utf16(0, 11), plus);
        assert_eq!(index.offset(plus), text.find('+').unwrap());
    }

    #[test]
    fn utf16_offsets_count_code_units_from_the_text_start() {
        let text = "😀a\nσ😀b";
        let index = LineIndex::new(text);
        assert_eq!(index.utf16_offset(Pos { line: 1, column: 2 }), 2);
        assert_eq!(index.utf16_offset(Pos { line: 2, column: 1 }), 4);
        assert_eq!(index.utf16_offset(Pos { line: 2, column: 3 }), 7);
    }

    #[test]
    fn offsets_round_trip_across_lines() {
        let text = "a\nbé\n\nc";
        let index = LineIndex::new(text);
        for (offset, _) in text.char_indices() {
            assert_eq!(index.offset(index.pos(offset)), offset, "offset {offset}");
        }
        assert_eq!(index.pos(text.len()), Pos { line: 4, column: 2 });
    }

    #[test]
    fn positions_past_the_text_clamp_to_its_end() {
        let index = LineIndex::new("ab\n");
        assert_eq!(
            index.offset(Pos {
                line: 1,
                column: 99
            }),
            2
        );
        assert_eq!(index.offset(Pos { line: 9, column: 1 }), 3);
        assert_eq!(index.line_end_pos(1), Pos { line: 1, column: 3 });
    }
}
