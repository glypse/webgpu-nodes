//! Where the ids of everything the model creates come from.

use std::sync::atomic::{AtomicU64, Ordering};

/// Makes the ids of nodes, links, definitions, items, variables, frames and assets.
///
/// `Sequential` gives `id1`, `id2`, ... in call order, so scenarios can refer
/// to what an earlier command created; the app uses `Random` UUIDs.
#[derive(Debug)]
pub enum IdSource {
    Random,
    Sequential(AtomicU64),
}

impl IdSource {
    pub fn sequential() -> Self {
        Self::Sequential(AtomicU64::new(0))
    }

    pub fn next_id(&self) -> String {
        match self {
            Self::Random => uuid::Uuid::new_v4().to_string(),
            Self::Sequential(n) => format!("id{}", n.fetch_add(1, Ordering::Relaxed) + 1),
        }
    }
}

impl Default for IdSource {
    fn default() -> Self {
        Self::Random
    }
}
