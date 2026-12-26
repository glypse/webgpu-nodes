//! Turns text into tokens and comments. Newlines are tokens: the parser decides
//! whether they end a statement.

use crate::ast::Pos;
use crate::error::{Code, Error};

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    /// A name or keyword. Keywords are contextual, so the lexer never reserves them.
    Ident(String),
    /// A numeric literal as written, suffix included.
    Number(String),
    Str(String),
    /// A `"""…"""` string, verbatim.
    RawStr(String),
    /// Punctuation and operators, as written.
    Op(&'static str),
    Newline,
    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub tok: Tok,
    pub pos: Pos,
    /// Byte offsets into the source.
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Comment {
    pub pos: Pos,
    /// Text after `//`, trimmed.
    pub text: String,
    /// True when no token precedes the comment on its line.
    pub own_line: bool,
}

pub struct Lexed {
    pub tokens: Vec<Token>,
    pub comments: Vec<Comment>,
    pub errors: Vec<Error>,
}

const OPS3: [&str; 2] = ["<<=", ">>="];
const OPS2: [&str; 21] = [
    "==", "!=", "<=", ">=", "&&", "||", "<<", ">>", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
    "->", "=>", "**", "..", "::",
];
const OPS1: &str = "()[]{},:;=<>+-*/%&|^~!?.@";

pub fn lex(source: &str) -> Lexed {
    let mut lexer = Lexer {
        src: source,
        bytes: source.as_bytes(),
        i: 0,
        line: 1,
        column: 1,
        last_token_line: 0,
        out: Lexed {
            tokens: Vec::new(),
            comments: Vec::new(),
            errors: Vec::new(),
        },
    };
    lexer.run();
    let end = Pos {
        line: lexer.line,
        column: lexer.column,
    };
    lexer.out.tokens.push(Token {
        tok: Tok::Eof,
        pos: end,
        start: source.len(),
        end: source.len(),
    });
    lexer.out
}

struct Lexer<'a> {
    src: &'a str,
    bytes: &'a [u8],
    i: usize,
    line: u32,
    column: u32,
    last_token_line: u32,
    out: Lexed,
}

impl Lexer<'_> {
    fn peek(&self, offset: usize) -> u8 {
        self.bytes.get(self.i + offset).copied().unwrap_or(0)
    }

    fn pos(&self) -> Pos {
        Pos {
            line: self.line,
            column: self.column,
        }
    }

    /// Moves one byte. Columns count characters, so continuation bytes don't advance them.
    fn bump(&mut self) {
        let b = self.bytes[self.i];
        self.i += 1;
        if b == b'\n' {
            self.line += 1;
            self.column = 1;
        } else if b & 0xC0 != 0x80 {
            self.column += 1;
        }
    }

    fn push(&mut self, tok: Tok, pos: Pos, start: usize) {
        self.last_token_line = pos.line;
        self.out.tokens.push(Token {
            tok,
            pos,
            start,
            end: self.i,
        });
    }

    fn error(&mut self, pos: Pos, message: impl Into<String>) {
        self.out.errors.push(Error::new(pos, Code::Syntax, message));
    }

    fn run(&mut self) {
        while self.i < self.bytes.len() {
            let b = self.peek(0);
            let pos = self.pos();
            let start = self.i;
            match b {
                b' ' | b'\t' | b'\r' => self.bump(),
                b'\n' => {
                    self.bump();
                    self.push(Tok::Newline, pos, start);
                }
                b'/' if self.peek(1) == b'/' => self.comment(),
                b'"' => self.string(),
                b'0'..=b'9' => self.number(),
                b'.' if self.peek(1).is_ascii_digit() => self.number(),
                b'A'..=b'Z' | b'a'..=b'z' | b'_' => self.ident(),
                _ => self.punct(),
            }
        }
    }

    fn comment(&mut self) {
        let pos = self.pos();
        let own_line = self.last_token_line != pos.line;
        self.bump();
        self.bump();
        let start = self.i;
        while self.i < self.bytes.len() && self.peek(0) != b'\n' {
            self.bump();
        }
        let text = self.src[start..self.i].trim().to_string();
        self.out.comments.push(Comment {
            pos,
            text,
            own_line,
        });
    }

    fn ident(&mut self) {
        let pos = self.pos();
        let start = self.i;
        while self.peek(0).is_ascii_alphanumeric() || self.peek(0) == b'_' {
            self.bump();
        }
        let text = self.src[start..self.i].to_string();
        self.push(Tok::Ident(text), pos, start);
    }

    fn number(&mut self) {
        let pos = self.pos();
        let start = self.i;
        if self.peek(0) == b'0' && (self.peek(1) == b'x' || self.peek(1) == b'X') {
            self.bump();
            self.bump();
            while self.peek(0).is_ascii_hexdigit() {
                self.bump();
            }
        } else {
            while self.peek(0).is_ascii_digit() {
                self.bump();
            }
            if self.peek(0) == b'.' && self.peek(1).is_ascii_digit() {
                self.bump();
                while self.peek(0).is_ascii_digit() {
                    self.bump();
                }
            } else if self.peek(0) == b'.'
                && !self.peek(1).is_ascii_alphabetic()
                && self.peek(1) != b'.'
                && self.peek(1) != b'_'
            {
                // `2.` is a float literal in WGSL.
                self.bump();
            }
            if self.peek(0) == b'e' || self.peek(0) == b'E' {
                let signed = matches!(self.peek(1), b'+' | b'-');
                let digit_at = if signed { 2 } else { 1 };
                if self.peek(digit_at).is_ascii_digit() {
                    self.bump();
                    if signed {
                        self.bump();
                    }
                    while self.peek(0).is_ascii_digit() {
                        self.bump();
                    }
                }
            }
        }
        if matches!(self.peek(0), b'i' | b'u' | b'f' | b'h')
            && !self.peek(1).is_ascii_alphanumeric()
            && self.peek(1) != b'_'
        {
            self.bump();
        }
        let text = self.src[start..self.i].to_string();
        self.push(Tok::Number(text), pos, start);
    }

    fn string(&mut self) {
        let pos = self.pos();
        let start = self.i;
        if self.peek(1) == b'"' && self.peek(2) == b'"' {
            self.raw_string(pos, start);
            return;
        }
        self.bump();
        let mut text = String::new();
        loop {
            match self.peek(0) {
                0 if self.i >= self.bytes.len() => {
                    self.error(pos, "unterminated string; close it with a \"");
                    break;
                }
                b'\n' => {
                    self.error(
                        pos,
                        "unterminated string; close it with a \" before the line ends",
                    );
                    break;
                }
                b'"' => {
                    self.bump();
                    break;
                }
                b'\\' => {
                    let escape_pos = self.pos();
                    self.bump();
                    if self.i >= self.bytes.len() {
                        self.error(pos, "unterminated string; close it with a \"");
                        break;
                    }
                    let c = self.peek(0);
                    self.bump();
                    match c {
                        b'\\' => text.push('\\'),
                        b'"' => text.push('"'),
                        b'n' => text.push('\n'),
                        b't' => text.push('\t'),
                        b'r' => text.push('\r'),
                        b'0' => text.push('\0'),
                        b'u' => self.unicode_escape(escape_pos, &mut text),
                        _ => self.error(
                            escape_pos,
                            format!(
                                "unknown escape \"\\{}\"; use \\\\, \\\", \\n, \\t, \\r, \\0 or \\u{{…}}",
                                c as char
                            ),
                        ),
                    }
                }
                _ => {
                    let ch_start = self.i;
                    self.bump();
                    while self.i < self.bytes.len() && self.peek(0) & 0xC0 == 0x80 {
                        self.bump();
                    }
                    text.push_str(&self.src[ch_start..self.i]);
                }
            }
        }
        self.push(Tok::Str(text), pos, start);
    }

    /// The `{…}` after `\u`: a character by its hexadecimal code point.
    fn unicode_escape(&mut self, escape_pos: Pos, text: &mut String) {
        let mut digits = String::new();
        let closed = self.peek(0) == b'{' && {
            self.bump();
            while self.peek(0).is_ascii_hexdigit() && digits.len() < 6 {
                digits.push(self.peek(0) as char);
                self.bump();
            }
            self.peek(0) == b'}' && {
                self.bump();
                true
            }
        };
        match u32::from_str_radix(&digits, 16).ok().and_then(char::from_u32) {
            Some(c) if closed => text.push(c),
            _ => self.error(
                escape_pos,
                "a \\u escape is a character's code in hexadecimal between braces, such as \\u{301}",
            ),
        }
    }

    fn raw_string(&mut self, pos: Pos, start: usize) {
        self.bump();
        self.bump();
        self.bump();
        let content_start = self.i;
        loop {
            if self.i >= self.bytes.len() {
                self.error(pos, "unterminated \"\"\" string; close it with \"\"\"");
                let text = self.src[content_start..].to_string();
                self.push(Tok::RawStr(text), pos, start);
                return;
            }
            if self.peek(0) == b'"' && self.peek(1) == b'"' && self.peek(2) == b'"' {
                let text = self.src[content_start..self.i].to_string();
                self.bump();
                self.bump();
                self.bump();
                self.push(Tok::RawStr(text), pos, start);
                return;
            }
            self.bump();
        }
    }

    fn punct(&mut self) {
        let pos = self.pos();
        let start = self.i;
        let rest = &self.src[self.i..];
        for op in OPS3.iter().chain(OPS2.iter()) {
            if rest.starts_with(op) {
                for _ in 0..op.len() {
                    self.bump();
                }
                self.push(Tok::Op(op), pos, start);
                return;
            }
        }
        let c = rest.chars().next().unwrap_or('\0');
        if let Some(op) = OPS1.find(c).map(|idx| &OPS1[idx..idx + c.len_utf8()]) {
            for _ in 0..c.len_utf8() {
                self.bump();
            }
            self.push(Tok::Op(static_op(op)), pos, start);
            return;
        }
        for _ in 0..c.len_utf8() {
            self.bump();
        }
        self.error(pos, format!("unexpected character \"{c}\"; remove it"));
    }
}

/// Maps a one-character slice of `OPS1` to its `'static` spelling.
fn static_op(op: &str) -> &'static str {
    const SINGLE: [&str; 24] = [
        "(", ")", "[", "]", "{", "}", ",", ":", ";", "=", "<", ">", "+", "-", "*", "/", "%", "&",
        "|", "^", "~", "!", "?", ".",
    ];
    const AT: &str = "@";
    if op == AT {
        return AT;
    }
    SINGLE
        .iter()
        .copied()
        .find(|s| *s == op)
        .expect("OPS1 lists only the single-character operators above")
}
