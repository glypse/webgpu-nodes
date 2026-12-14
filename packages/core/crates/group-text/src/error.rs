use std::fmt;

use serde_json::{Value, json};

use crate::ast::Pos;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    /// The text isn't valid group text.
    Syntax,
    /// A spelling or construct the language refuses, with its replacement in the message.
    Unsupported,
    /// A binding whose name starts with `_`, reserved for printer handles.
    ReservedName,
    /// Bitwise or logical operators mixed without parentheses.
    OperatorMix,
    /// A node type (or group) that isn't in the registry.
    UnknownNode,
    /// A socket a node or group doesn't have.
    UnknownSocket,
    /// A setting a node doesn't have.
    UnknownSetting,
    /// An option a setting doesn't have.
    UnknownOption,
    /// A name that isn't bound, or an attribute that doesn't exist.
    UnknownName,
    /// A name bound twice in one scope.
    Reassign,
    /// Something the registry or the builder rejects about types or sockets.
    Type,
}

impl Code {
    pub fn as_str(self) -> &'static str {
        match self {
            Code::Syntax => "syntax",
            Code::Unsupported => "unsupported",
            Code::ReservedName => "reserved-name",
            Code::OperatorMix => "operator-mix",
            Code::UnknownNode => "unknown-node",
            Code::UnknownSocket => "unknown-socket",
            Code::UnknownSetting => "unknown-setting",
            Code::UnknownOption => "unknown-option",
            Code::UnknownName => "unknown-name",
            Code::Reassign => "reassign",
            Code::Type => "type",
        }
    }
}

/// One error. `message` is `<what>; <fix>`, and `Display` prints the whole line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub line: u32,
    pub column: u32,
    pub code: Code,
    pub message: String,
}

impl Error {
    pub fn new(pos: Pos, code: Code, message: impl Into<String>) -> Self {
        Self {
            line: pos.line,
            column: pos.column,
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{} {}: {}",
            self.line,
            self.column,
            self.code.as_str(),
            self.message
        )
    }
}

impl std::error::Error for Error {}

impl Error {
    /// `{ line, column, code, message }`, as the editor reads a diagnostic.
    pub fn to_json(&self) -> Value {
        json!({
            "line": self.line,
            "column": self.column,
            "code": self.code.as_str(),
            "message": self.message,
        })
    }
}

/// A spelling that was accepted, with the form the editor names. Printed like an
/// error, with `note` for the code, and returned with a successful build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub line: u32,
    pub column: u32,
    pub message: String,
}

impl Note {
    pub fn new(pos: Pos, message: impl Into<String>) -> Self {
        Self {
            line: pos.line,
            column: pos.column,
            message: message.into(),
        }
    }
}

impl fmt::Display for Note {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{} note: {}", self.line, self.column, self.message)
    }
}

impl Note {
    /// `{ line, column, code: "note", message }`, the shape of an error, so the two read alike.
    pub fn to_json(&self) -> Value {
        json!({
            "line": self.line,
            "column": self.column,
            "code": "note",
            "message": self.message,
        })
    }
}
