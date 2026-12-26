//! What links do with textures, and the renders a frame needs.

use rustc_hash::FxHashSet;
use std::cell::RefCell;
use std::rc::Rc;

use super::sources::{Instance, SocketRef, TextureResolution, TextureSource, TextureSources};
use crate::codegen::CodegenGraph;
use crate::graph::{FRAG_OUTPUT, GROUP_OUTPUT, GraphEdge};
use crate::zones::OrderedMap;

/// What a link does with a texture, at a group instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextureLink {
    /// A texture linked to a value: sampled at the pixel.
    Sample,
    /// A value linked to a Texture input: rendered to a texture first.
    Render { id: String },
    /// Nothing it can read: it's drawn red, with why.
    Invalid { reason: String },
}

/// The textures of the graph as compiled, the same `TextureSources`
/// codegen reads: what each link does with them, and the renders the frame needs.
pub struct PassAnalysis<'g> {
    pub sources: Rc<TextureSources<'g>>,
    graph: CodegenGraph<'g>,
    renders: RefCell<Option<OrderedMap<SocketRef>>>,
}

impl<'g> PassAnalysis<'g> {
    pub fn new(graph: CodegenGraph<'g>) -> Self {
        Self::with_sources(graph, TextureSources::new(graph))
    }

    /// Reads textures through `sources`, which another analysis may share.
    pub fn with_sources(graph: CodegenGraph<'g>, sources: Rc<TextureSources<'g>>) -> Self {
        Self {
            sources,
            graph,
            renders: RefCell::new(None),
        }
    }

    /// What `edge`, of the document computed at `path`, does with a texture, if anything.
    pub fn link(&self, path: &[String], edge: &GraphEdge) -> Option<TextureLink> {
        let instance = self.sources.instance(path)?;
        self.link_in(path, &instance, edge)
    }

    /// `link`, for an instance already looked up: the types come from its per-node cache.
    pub fn link_in(
        &self,
        path: &[String],
        instance: &Instance<'g>,
        edge: &GraphEdge,
    ) -> Option<TextureLink> {
        let target = instance.doc.node(&edge.target)?;
        let target_type = instance.types(target).input_type(&edge.target_handle);
        if target_type.is_some_and(|t| t.is_buffer()) {
            return self
                .sources
                .buffer_refusal(path, &edge.source)
                .map(|reason| TextureLink::Invalid { reason });
        }
        if target_type.is_some_and(|t| t.is_texture()) {
            if self
                .sources
                .feed(path, &edge.target, &edge.target_handle)?
                .id
                != edge.id
            {
                return None;
            }
            return match &*self
                .sources
                .input_rc(path, &edge.target, &edge.target_handle)
            {
                TextureResolution::Invalid {
                    reason,
                    edge: found,
                } if *found == edge.id => Some(TextureLink::Invalid {
                    reason: reason.clone(),
                }),
                TextureResolution::Source(TextureSource::Render { id, .. }) => {
                    Some(TextureLink::Render { id: id.clone() })
                }
                _ => None,
            };
        }
        let source_type = instance.output_type(&edge.source, &edge.source_handle);
        if !source_type.is_texture() {
            return None;
        }
        Some(
            match &*self
                .sources
                .output_rc(path, &edge.source, &edge.source_handle)
            {
                TextureResolution::Invalid { reason, .. } => TextureLink::Invalid {
                    reason: reason.clone(),
                },
                TextureResolution::Source(_) => TextureLink::Sample,
            },
        )
    }

    /// The values the frame renders to textures, by texture id, in the order the
    /// walk from the frame's outputs finds them: a pass each.
    pub fn renders(&self) -> OrderedMap<SocketRef> {
        if let Some(cached) = &*self.renders.borrow() {
            return cached.clone();
        }
        let mut renders = OrderedMap::default();
        let mut seen = FxHashSet::default();
        let outputs = self
            .graph
            .project
            .root()
            .nodes()
            .iter()
            .filter(|n| n.is(FRAG_OUTPUT))
            .map(|n| n.id.clone())
            .collect();
        self.walk(&[], outputs, &mut seen, &mut renders);
        *self.renders.borrow_mut() = Some(renders.clone());
        renders
    }

    fn walk(
        &self,
        path: &[String],
        seeds: Vec<String>,
        seen: &mut FxHashSet<(u32, usize)>,
        renders: &mut OrderedMap<SocketRef>,
    ) {
        let Some(instance) = self.sources.instance(path) else {
            return;
        };
        let mut queue = seeds;
        let mut next = 0;
        while let Some(id) = queue.get(next).cloned() {
            next += 1;
            // A node missing from the document has no links and no definition, so
            // all of them can share one key.
            let index = instance.doc.node_index(&id).unwrap_or(usize::MAX);
            if !seen.insert((instance.id, index)) {
                continue;
            }
            for edge in instance.edges_into(&id) {
                if let Some(TextureLink::Render { .. }) = self.link(path, edge)
                    && let TextureResolution::Source(TextureSource::Render { id, target, .. }) =
                        &*self
                            .sources
                            .input_rc(path, &edge.target, &edge.target_handle)
                {
                    renders.insert(id.clone(), target.clone());
                }
                queue.push(edge.source.clone());
            }
            let def = instance
                .doc
                .node(&id)
                .and_then(|n| n.definition_ref())
                .and_then(|r| self.graph.project.document(r));
            if let Some(def) = def {
                let outputs = def
                    .nodes()
                    .iter()
                    .filter(|n| n.is(GROUP_OUTPUT))
                    .map(|n| n.id.clone())
                    .collect();
                let inner: Vec<String> = path.iter().cloned().chain([id.clone()]).collect();
                self.walk(&inner, outputs, seen, renders);
            }
        }
    }
}
