//! Headless shader graph: document model, type inference and WGSL codegen.

pub mod archive;
pub mod assets;
pub mod catalog;
pub mod codegen;
pub mod color;
pub mod compatibility;
pub mod compute;
pub mod curve;
pub mod enums;
pub mod evaluate;
pub mod export;
pub mod frame;
pub mod given;
pub mod graph;
pub mod layout;
pub mod library;
#[cfg(test)]
mod library_encode;
mod library_format;
mod library_reader;
pub mod node_tables;
pub mod nodes;
pub mod passes;
pub mod props;
pub mod ramp;
#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;
pub mod topo;
pub mod types;
mod ufuzzy;
pub mod zones;

pub use codegen::{ShaderProgram, UniformBlock, UniformField, UniformScalar, UniformValue};
