//! `linkAnalysis`: the pass and frame value analyses of one document, answered as what changed
//! since the answer the front end holds. An edit changes a few of them, and sending them all
//! costs more than finding them.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};

use rustc_hash::{FxHashMap, FxHashSet};

use super::GraphModel;
use super::query_results::{FrameLinkWire, LinkAnalysisWire, TextureLinkWire};
use crate::codegen::CodegenGraph;
use crate::frame::FrameValueAnalysis;
use crate::passes::{PassAnalysis, TextureSources};

/// The most documents' answers kept.
const PATHS_KEPT: usize = 32;

/// What the front end holds of one document's analyses.
#[derive(Default)]
struct Held {
    version: u64,
    pass: FxHashMap<String, Option<TextureLinkWire>>,
    outputs: FxHashMap<String, Vec<(String, bool)>>,
    frame: FxHashMap<String, Option<FrameLinkWire>>,
}

/// The answers last given out, by path, each with the version the front end then holds.
#[derive(Default)]
pub struct LinkStore {
    held: RefCell<Vec<(Vec<String>, Held)>>,
}

/// The versions given out, which no two answers share, of any model.
static VERSIONS: AtomicU64 = AtomicU64::new(0);

impl Clone for LinkStore {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// Records `new` for `id` in `held` and `wire` if it isn't what `held` has.
fn note<T: Clone + PartialEq>(
    held: &mut FxHashMap<String, T>,
    wire: &mut indexmap::IndexMap<String, T>,
    id: &str,
    new: T,
) {
    if held.get(id) != Some(&new) {
        held.insert(id.to_owned(), new.clone());
        wire.insert(id.to_owned(), new);
    }
}

/// Drops from `held` the ids not in `present`, which hold all of the ids the caller noted.
fn forget<T>(
    held: &mut FxHashMap<String, T>,
    present: impl Iterator<Item = String>,
    count: usize,
) -> Vec<String> {
    if held.len() <= count {
        return Vec::new();
    }
    let present: FxHashSet<String> = present.collect();
    let gone: Vec<String> = held
        .keys()
        .filter(|id| !present.contains(*id))
        .cloned()
        .collect();
    for id in &gone {
        held.remove(id);
    }
    gone
}

impl GraphModel {
    /// The analyses of the document at `path` as changed since the answer with version `since`
    /// (whole when that isn't the last given out for the path).
    pub(crate) fn link_analysis(&self, path: &[String], since: Option<u64>) -> LinkAnalysisWire {
        let graph = CodegenGraph {
            project: &self.project,
            resolver: &self.resolver,
        };
        let sources = TextureSources::new(graph);
        let passes = PassAnalysis::with_sources(graph, sources.clone());
        let last = self.plans.last();
        let frames = FrameValueAnalysis::after_with(
            graph,
            sources.clone(),
            last.as_deref()
                .map(|cached| (&cached.reuse.frame, &cached.plan.frame)),
        );
        let instance = sources.instance(path);
        let doc = instance
            .as_ref()
            .map_or_else(|| self.document_at(path), |instance| instance.doc);

        let mut kept = self.links.held.borrow_mut();
        let at = kept.iter().position(|(key, _)| key == path);
        let continues = at.is_some_and(|at| Some(kept[at].1.version) == since);
        let mut held = match at {
            Some(at) if continues => std::mem::take(&mut kept[at].1),
            _ => Held::default(),
        };
        let mut wire = LinkAnalysisWire {
            full: !continues,
            ..LinkAnalysisWire::default()
        };

        for edge in doc.edges() {
            let (pass, frame) = match &instance {
                Some(instance) => (
                    passes
                        .link_in(path, instance, edge)
                        .as_ref()
                        .map(TextureLinkWire::from),
                    frames
                        .link_in(instance, edge)
                        .as_ref()
                        .map(FrameLinkWire::from),
                ),
                None => (None, None),
            };
            note(&mut held.pass, &mut wire.pass, &edge.id, pass);
            note(&mut held.frame, &mut wire.frame, &edge.id, frame);
        }
        let edges = doc.edges().len();
        let ids = || doc.edges().iter().map(|edge| edge.id.clone());
        wire.pass_removed = forget(&mut held.pass, ids(), edges);
        wire.frame_removed = forget(&mut held.frame, ids(), edges);

        let mut flags: Vec<bool> = Vec::new();
        for (index, node) in doc.nodes().iter().enumerate() {
            flags.clear();
            let fresh = match &instance {
                Some(instance) => {
                    let types = instance.types(node);
                    flags.extend(
                        types
                            .resolved_outputs
                            .iter()
                            .map(|o| frames.output_at(instance, Some(index), &o.id).is_frame()),
                    );
                    let same = held.outputs.get(&node.id).is_some_and(|old| {
                        old.len() == flags.len()
                            && old
                                .iter()
                                .zip(types.resolved_outputs.iter().zip(&flags))
                                .all(|((id, f), (o, g))| *id == o.id && f == g)
                    });
                    (!same).then(|| {
                        types
                            .resolved_outputs
                            .iter()
                            .zip(&flags)
                            .map(|(o, &f)| (o.id.clone(), f))
                            .collect::<Vec<_>>()
                    })
                }
                None => {
                    let outputs: Vec<(String, bool)> = self
                        .resolve_node_outputs_at(&node.id, path)
                        .into_iter()
                        .map(|o| (o.id, false))
                        .collect();
                    (held.outputs.get(&node.id) != Some(&outputs)).then_some(outputs)
                }
            };
            if let Some(outputs) = fresh {
                wire.outputs
                    .insert(node.id.clone(), outputs.iter().cloned().collect());
                held.outputs.insert(node.id.clone(), outputs);
            }
        }
        wire.outputs_removed = forget(
            &mut held.outputs,
            doc.nodes().iter().map(|node| node.id.clone()),
            doc.nodes().len(),
        );

        let changed = wire.full
            || !(wire.pass.is_empty()
                && wire.pass_removed.is_empty()
                && wire.outputs.is_empty()
                && wire.outputs_removed.is_empty()
                && wire.frame.is_empty()
                && wire.frame_removed.is_empty());
        if changed {
            held.version = VERSIONS.fetch_add(1, Ordering::Relaxed) + 1;
        } else {
            held.version = since.unwrap_or_default();
        }
        wire.version = held.version;
        match at {
            Some(at) => kept[at].1 = held,
            None => {
                if kept.len() >= PATHS_KEPT {
                    kept.remove(0);
                }
                kept.push((path.to_vec(), held));
            }
        }
        wire
    }
}
