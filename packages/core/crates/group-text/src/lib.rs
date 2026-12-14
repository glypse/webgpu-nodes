pub mod ast;
pub mod error;
mod lexer;
mod parser;

pub use error::{Code, Error};
pub use parser::parse;
