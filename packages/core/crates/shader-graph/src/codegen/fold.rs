//! Constant folding while generating WGSL. A node whose inputs are all literals
//! is evaluated with its CPU implementation and its outputs are written as
//! literals, so the shader holds the values the frame evaluator computes.

use std::cell::Cell;
use std::collections::BTreeMap;

use crate::types::{CpuInputs, Value, WgslType};

/// A value a folded output or a literal input holds, with its type.
pub(super) type Known = (WgslType, Value);

/// The inputs of a fold: every input of the node, as the folded node reads it.
/// A read of an input that wasn't gathered marks the fold as failed rather
/// than inventing a value for it.
pub(super) struct KnownInputs<'a> {
    pub values: &'a BTreeMap<String, Value>,
    pub operands: &'a BTreeMap<String, Vec<Value>>,
    pub present: &'a [String],
    pub missing: Cell<bool>,
}

impl CpuInputs for KnownInputs<'_> {
    fn input(&self, id: &str) -> Value {
        self.values.get(id).cloned().unwrap_or_else(|| {
            self.missing.set(true);
            vec![0.0]
        })
    }

    fn operands(&self, id: &str) -> Vec<Value> {
        self.operands.get(id).cloned().unwrap_or_else(|| {
            self.missing.set(true);
            Vec::new()
        })
    }

    fn is_present(&self, id: &str) -> bool {
        self.present.iter().any(|p| p == id)
    }
}
