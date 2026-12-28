//! Groups: creating, grouping a selection, ungrouping, and editing a group's
//! interface (inputs, outputs, enums, type variables).

use rustc_hash::FxHashSet;

use super::model::{GraphModel, clone_subgraph};
use super::model_interface::fit_type_owners;
use super::{
    GROUP_INPUT, GROUP_OUTPUT, GraphDocument, GraphEdge, GraphNode, GroupRef, GroupSide,
    NODE_GROUP, Point, ROOT_ID,
};
use crate::enums::{fit_variants, is_under, owner_chain, owner_exists, shown_apart};
use crate::library::{self, is_library_ref};
use crate::types::{
    EnumVariant, GroupHandleDef, HandleType, InputOwner, InputValue, TypeVariable, WgslType,
    toggle_variants,
};
use crate::zones::paired_output_id;

const UNGROUPABLE_TYPES: [&str; 3] = ["frag-output", GROUP_INPUT, GROUP_OUTPUT];
const GROUP_OFFSET: f64 = 300.0;

#[derive(Clone, Copy, Debug)]
struct SelectionBounds {
    min_x: f64,
    max_x: f64,
    min_y: f64,
    max_y: f64,
}

impl SelectionBounds {
    fn centre(self) -> Point {
        Point::new(
            (self.min_x + self.max_x) / 2.0,
            (self.min_y + self.max_y) / 2.0,
        )
    }
}

/// A group definition that pruning would remove.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrunableGroup {
    pub reference: String,
    pub label: String,
    /// Its nodes, not counting the group's input and output boundaries.
    pub node_count: usize,
}

fn reachable_from(doc: &GraphDocument, starts: &[&str]) -> FxHashSet<String> {
    let mut seen: FxHashSet<String> = starts.iter().map(|s| (*s).to_owned()).collect();
    let mut stack: Vec<String> = seen.iter().cloned().collect();
    while let Some(current) = stack.pop() {
        let mut next: Vec<&str> = doc
            .edges_from(&current)
            .map(|e| e.target.as_str())
            .collect();
        // A zone's output depends on its input without a link saying so.
        if let Some(output) = doc.node(&current).and_then(paired_output_id) {
            next.push(output);
        }
        for n in next {
            if seen.insert(n.to_owned()) {
                stack.push(n.to_owned());
            }
        }
    }
    seen
}

impl GraphModel {
    /// "Group N", the next label no user group has.
    fn next_group_label(&self) -> String {
        let labels: FxHashSet<&str> = self
            .project
            .definitions
            .iter()
            .filter(|(k, _)| k.as_str() != ROOT_ID)
            .filter_map(|(_, d)| d.label.as_deref())
            .collect();
        (1..)
            .map(|n| format!("Group {n}"))
            .find(|l| !labels.contains(l.as_str()))
            .expect("unbounded")
    }

    /// Add an empty group (one input passed to one output) to the active
    /// document. Returns the group node's id.
    pub fn create_group(&mut self, position: Point) -> Option<String> {
        if self.is_locked() {
            return None;
        }
        let (input_node, output_node) = (self.next_id(), self.next_id());
        let input = GroupHandleDef::new(self.next_id(), "Input 1", WgslType::F32.into());
        let output = GroupHandleDef::new(self.next_id(), "Output 1", WgslType::F32.into());
        let mut inner_in = GraphNode::new(self.next_id(), GROUP_INPUT, Point::new(-200.0, 0.0));
        inner_in.id = input_node.clone();
        let mut inner_out = GraphNode::new(self.next_id(), GROUP_OUTPUT, Point::new(200.0, 0.0));
        inner_out.id = output_node.clone();
        let mut definition = GraphDocument::from_parts(
            vec![inner_in, inner_out],
            vec![GraphEdge {
                id: self.next_id(),
                source: input_node,
                source_handle: input.id.clone(),
                target: output_node,
                target_handle: output.id.clone(),
            }],
        );
        definition.label = Some(self.next_group_label());
        definition.inputs = vec![input];
        definition.outputs = vec![output];
        self.add_instance_of(definition, position)
    }

    fn add_instance_of(&mut self, definition: GraphDocument, position: Point) -> Option<String> {
        let reference = self.next_id();
        let mut node = GraphNode::new(self.next_id(), NODE_GROUP, position);
        node.group = Some(GroupRef {
            definition_ref: reference.clone(),
            locked: false,
        });
        let id = node.id.clone();
        let key = self.active_definition_ref();
        self.project.definitions.insert(reference, definition);
        self.project.definitions.get_mut(&key)?.add_node(node);
        self.changed();
        Some(id)
    }

    /// Add another instance of an existing definition to the active document.
    pub fn add_group_instance(&mut self, definition_ref: &str, position: Point) -> Option<String> {
        let reachable = self.project.definitions.contains_key(definition_ref)
            || self.project.library_entry_unheld(definition_ref).is_some();
        if self.is_locked()
            || definition_ref == ROOT_ID
            || !reachable
            || self.would_create_group_cycle(definition_ref)
        {
            return None;
        }
        // A library group the project reads unheld is held now, as the instance needs it.
        self.project.hold_library_entry(definition_ref);
        let locked = is_library_ref(definition_ref)
            || self
                .project
                .definitions
                .get(definition_ref)
                .is_some_and(|def| def.locked);
        let mut node = GraphNode::new(self.next_id(), NODE_GROUP, position);
        node.group = Some(GroupRef {
            definition_ref: definition_ref.to_owned(),
            locked,
        });
        let id = node.id.clone();
        let key = self.active_definition_ref();
        self.project.definitions.get_mut(&key)?.add_node(node);
        self.changed();
        Some(id)
    }

    /// The documents holding an instance of `definition_ref`. Only user documents hold
    /// instances of user groups, so editing those instances never copies a library document.
    fn keys_with_instances(&self, definition_ref: &str) -> Vec<String> {
        self.project
            .definitions
            .iter()
            .filter(|(_, doc)| {
                doc.nodes()
                    .iter()
                    .any(|n| n.definition_ref() == Some(definition_ref))
            })
            .map(|(key, _)| key.clone())
            .collect()
    }

    /// Whether an instance of `definition_ref` in the active document would
    /// contain itself.
    pub fn would_create_group_cycle(&self, definition_ref: &str) -> bool {
        let active = self.active_definition_ref();
        if active == definition_ref {
            return true;
        }
        let mut seen = FxHashSet::default();
        let mut stack = vec![definition_ref.to_owned()];
        while let Some(current) = stack.pop() {
            if current == active {
                return true;
            }
            if !seen.insert(current.clone()) {
                continue;
            }
            if let Some(doc) = self.project.document(&current) {
                stack.extend(doc.group_refs().map(str::to_owned));
            }
        }
        false
    }

    /// Grouping collapses the selection into one node. If a path leaves the
    /// selection and comes back into it (zone dependencies included), that
    /// node would depend on itself.
    fn grouping_would_create_cycle(&self, selection: &FxHashSet<String>) -> bool {
        let doc = self.active_document();
        let outside: Vec<&str> = doc
            .edges()
            .iter()
            .filter(|e| selection.contains(&e.source) && !selection.contains(&e.target))
            .map(|e| e.target.as_str())
            .collect();
        reachable_from(doc, &outside)
            .iter()
            .any(|id| selection.contains(id))
    }

    /// Collapse nodes of the active document into a new group. Zones go as a
    /// whole: selecting either boundary brings in its partner and everything
    /// inside. Returns the group node's id.
    pub fn group_selection(&mut self, selected: &[String]) -> Option<String> {
        if self.is_locked() {
            return None;
        }
        let zones = self.active_zones();
        let frames = self.active_frames();
        // A frame is grouped with what it holds.
        let mut expanded = self.with_frame_contents(selected);
        for id in selected {
            if let Some(zone) = zones.zone_of(id) {
                expanded.insert(zone.input_id.clone());
                expanded.insert(zone.output_id.clone());
                expanded.extend(zone.members.iter().cloned());
            }
        }
        let doc = self.active_document().clone();
        let nodes: Vec<GraphNode> = doc
            .nodes()
            .iter()
            .filter(|n| {
                expanded.contains(&n.id) && !UNGROUPABLE_TYPES.contains(&n.node_type.as_str())
            })
            .cloned()
            .collect();
        if nodes.is_empty() || nodes.iter().all(|n| n.is(NODE_GROUP)) {
            return None;
        }
        let ids: FxHashSet<String> = nodes.iter().map(|n| n.id.clone()).collect();
        if self.grouping_would_create_cycle(&ids) {
            return None;
        }
        let bounds = self.selection_bounds(&doc, &nodes)?;
        let center = bounds.centre();

        let internal: Vec<&GraphEdge> = doc
            .edges()
            .iter()
            .filter(|e| ids.contains(&e.source) && ids.contains(&e.target))
            .collect();
        let incoming: Vec<&GraphEdge> = doc
            .edges()
            .iter()
            .filter(|e| !ids.contains(&e.source) && ids.contains(&e.target))
            .collect();
        let outgoing: Vec<&GraphEdge> = doc
            .edges()
            .iter()
            .filter(|e| ids.contains(&e.source) && !ids.contains(&e.target))
            .collect();
        let dedupe = |edges: &[&GraphEdge]| -> Vec<Vec<GraphEdge>> {
            let mut groups: Vec<((String, String), Vec<GraphEdge>)> = Vec::new();
            for e in edges {
                let key = (e.source.clone(), e.source_handle.clone());
                match groups.iter_mut().find(|(k, _)| *k == key) {
                    Some((_, list)) => list.push((*e).clone()),
                    None => groups.push((key, vec![(*e).clone()])),
                }
            }
            groups.into_iter().map(|(_, list)| list).collect()
        };
        let (deduped_in, deduped_out) = (dedupe(&incoming), dedupe(&outgoing));

        // Ids are allocated in the order the commands make them, so a scenario's
        // later commands can name what this one made: handles, then each boundary
        // node, the definition, the group node, and then the links.
        let inputs: Vec<GroupHandleDef> = deduped_in
            .iter()
            .enumerate()
            .map(|(i, group)| {
                let first = &group[0];
                let ty = self.resolve_output_handle_type(&first.source, &first.source_handle);
                GroupHandleDef::new(self.next_id(), format!("Input {}", i + 1), ty.into())
            })
            .collect();
        let input_node_id = self.next_id();
        let outputs: Vec<GroupHandleDef> = deduped_out
            .iter()
            .enumerate()
            .map(|(i, group)| {
                let first = &group[0];
                let ty = self.resolve_output_handle_type(&first.source, &first.source_handle);
                GroupHandleDef::new(self.next_id(), format!("Output {}", i + 1), ty.into())
            })
            .collect();
        let output_node_id = self.next_id();
        let reference = self.next_id();
        let group_id = self.next_id();
        let input_node = GraphNode {
            id: input_node_id.clone(),
            node_type: GROUP_INPUT.to_owned(),
            data: Default::default(),
            position: Point::new(bounds.min_x - GROUP_OFFSET, center.y),
            group: None,
            frame: None,
        };
        let output_node = GraphNode {
            id: output_node_id.clone(),
            node_type: GROUP_OUTPUT.to_owned(),
            data: Default::default(),
            position: Point::new(bounds.max_x + GROUP_OFFSET, center.y),
            group: None,
            frame: None,
        };
        let mut outer_edges: Vec<GraphEdge> = Vec::new();
        let mut inner_edges: Vec<GraphEdge> = Vec::new();
        for (group, handle) in deduped_in.iter().zip(&inputs) {
            let first = &group[0];
            outer_edges.push(GraphEdge {
                id: self.next_id(),
                source: first.source.clone(),
                source_handle: first.source_handle.clone(),
                target: group_id.clone(),
                target_handle: handle.id.clone(),
            });
            inner_edges.extend(group.iter().map(|e| GraphEdge {
                id: self.next_id(),
                source: input_node_id.clone(),
                source_handle: handle.id.clone(),
                target: e.target.clone(),
                target_handle: e.target_handle.clone(),
            }));
        }
        for (group, handle) in deduped_out.iter().zip(&outputs) {
            let first = &group[0];
            inner_edges.push(GraphEdge {
                id: self.next_id(),
                source: first.source.clone(),
                source_handle: first.source_handle.clone(),
                target: output_node_id.clone(),
                target_handle: handle.id.clone(),
            });
            outer_edges.extend(group.iter().map(|e| GraphEdge {
                id: self.next_id(),
                source: group_id.clone(),
                source_handle: handle.id.clone(),
                target: e.target.clone(),
                target_handle: e.target_handle.clone(),
            }));
        }
        let mut definition_nodes: Vec<GraphNode> = nodes.clone();
        // Frames left outside don't come along.
        for node in &mut definition_nodes {
            if node.frame.as_ref().is_some_and(|f| !ids.contains(f)) {
                node.frame = None;
            }
        }
        definition_nodes.extend([input_node, output_node]);
        let mut definition = GraphDocument::from_parts(
            definition_nodes,
            internal
                .iter()
                .map(|e| (*e).clone())
                .chain(inner_edges)
                .collect(),
        );
        definition.label = Some(self.next_group_label());
        definition.inputs = inputs;
        definition.outputs = outputs;
        let mut group_node = GraphNode::new(group_id.clone(), NODE_GROUP, center);
        group_node.group = Some(GroupRef {
            definition_ref: reference.clone(),
            locked: false,
        });
        group_node.frame = frames.common_frame(ids.iter().map(String::as_str));
        let touched: FxHashSet<&str> = internal
            .iter()
            .chain(&incoming)
            .chain(&outgoing)
            .map(|e| e.id.as_str())
            .collect();
        let key = self.active_definition_ref();
        self.project.definitions.insert(reference, definition);
        let doc = self.project.definitions.get_mut(&key)?;
        doc.retain_nodes(|n| !ids.contains(&n.id));
        doc.add_node(group_node);
        doc.retain_edges(|e| !touched.contains(e.id.as_str()));
        doc.add_edges(outer_edges);
        self.selected.clear();
        self.changed();
        Some(group_id)
    }

    /// Replace group nodes of the active document by what's inside them.
    /// Returns the ids of the freshly created inner nodes.
    pub fn ungroup_selection(&mut self, selected: &[String]) -> Vec<String> {
        if self.is_locked() {
            return Vec::new();
        }
        let groups: Vec<GraphNode> = self
            .active_document()
            .nodes()
            .iter()
            .filter(|n| selected.contains(&n.id) && n.is(NODE_GROUP) && n.group.is_some())
            .cloned()
            .collect();
        let fresh: Vec<String> = groups.iter().flat_map(|g| self.ungroup_node(g)).collect();
        self.selected.clone_from(&fresh);
        fresh
    }

    /// The extent of nodes at their positions, with the sizes they're estimated to
    /// have, as the editor measures them. `None` for no nodes.
    fn selection_bounds(
        &self,
        doc: &GraphDocument,
        nodes: &[GraphNode],
    ) -> Option<SelectionBounds> {
        nodes.iter().fold(None, |bounds, node| {
            let size = self.estimated_geometry(doc, node);
            let (x, y) = (node.position.x, node.position.y);
            let (right, bottom) = (x + size.width, y + size.height);
            Some(match bounds {
                None => SelectionBounds {
                    min_x: x,
                    max_x: right,
                    min_y: y,
                    max_y: bottom,
                },
                Some(b) => SelectionBounds {
                    min_x: b.min_x.min(x),
                    max_x: b.max_x.max(right),
                    min_y: b.min_y.min(y),
                    max_y: b.max_y.max(bottom),
                },
            })
        })
    }

    fn ungroup_node(&mut self, group_node: &GraphNode) -> Vec<String> {
        let Some(reference) = group_node.definition_ref() else {
            return Vec::new();
        };
        let Some(def) = self.project.document(reference).cloned() else {
            return Vec::new();
        };
        let inner_nodes: Vec<GraphNode> = def
            .nodes()
            .iter()
            .filter(|n| n.side().is_none())
            .cloned()
            .collect();
        // Re-center the inner nodes on the group node.
        let center = self
            .selection_bounds(&def, &inner_nodes)
            .map_or(Point::default(), |bounds| bounds.centre());
        let size = self.estimated_geometry(self.active_document(), group_node);
        let offset = Point::new(
            group_node.position.x + size.width / 2.0 - center.x,
            group_node.position.y + size.height / 2.0 - center.y,
        );
        let (mut nodes, edges, id_map) =
            clone_subgraph(&inner_nodes, def.edges(), offset, &self.ids);
        // What was in no frame of the group goes in the group node's.
        if let Some(frame) = &group_node.frame {
            for node in nodes.iter_mut().filter(|n| n.frame.is_none()) {
                node.frame = Some(frame.clone());
            }
        }
        let remap = |id: &str| id_map.get(id).cloned().unwrap_or_else(|| id.to_owned());
        let key = self.active_definition_ref();
        let Some(doc) = self.project.document(&key) else {
            return Vec::new();
        };
        let incoming: Vec<GraphEdge> = doc.edges_into(&group_node.id).cloned().collect();
        let outgoing: Vec<GraphEdge> = doc.edges_from(&group_node.id).cloned().collect();
        let mut boundary: Vec<GraphEdge> = Vec::new();
        // group-input handle -> inner target. Splice: outer source -> inner target.
        for inner in def.edges() {
            if def.node(&inner.source).and_then(GraphNode::side) != Some(GroupSide::Input) {
                continue;
            }
            let Some(feed) = incoming
                .iter()
                .find(|e| e.target_handle == inner.source_handle)
            else {
                continue;
            };
            boundary.push(GraphEdge {
                id: self.next_id(),
                source: feed.source.clone(),
                source_handle: feed.source_handle.clone(),
                target: remap(&inner.target),
                target_handle: inner.target_handle.clone(),
            });
        }
        // inner source -> group-output handle. Splice: inner source -> outer target(s).
        for inner in def.edges() {
            if def.node(&inner.target).and_then(GraphNode::side) != Some(GroupSide::Output) {
                continue;
            }
            for consumer in outgoing
                .iter()
                .filter(|e| e.source_handle == inner.target_handle)
            {
                boundary.push(GraphEdge {
                    id: self.next_id(),
                    source: remap(&inner.source),
                    source_handle: inner.source_handle.clone(),
                    target: consumer.target.clone(),
                    target_handle: consumer.target_handle.clone(),
                });
            }
        }
        let removed: FxHashSet<String> = incoming
            .iter()
            .chain(&outgoing)
            .map(|e| e.id.clone())
            .collect();
        let ids = nodes.iter().map(|n| n.id.clone()).collect();
        let Some(doc) = self.project.definitions.get_mut(&key) else {
            return Vec::new();
        };
        doc.retain_nodes(|n| n.id != group_node.id);
        doc.add_nodes(nodes);
        doc.retain_edges(|e| !removed.contains(&e.id));
        doc.add_edges(edges);
        doc.add_edges(boundary);
        self.changed();
        ids
    }

    pub fn set_group_label(&mut self, node_id: &str, label: &str) {
        let Some(reference) = self
            .node(node_id)
            .and_then(|n| n.definition_ref())
            .map(str::to_owned)
        else {
            return;
        };
        if !self.is_label_available(label, Some(&reference)) {
            return;
        }
        let label = label.trim();
        if let Some(doc) = self.project.definitions.get_mut(&reference) {
            doc.edit_meta(|meta| *meta.label = Some(label.to_owned()));
            self.changed();
        }
    }

    /// Whether a group may take `label`: not a node type's, a library entry's
    /// or another definition's. `exclude` is the definition being renamed.
    pub fn is_label_available(&self, label: &str, exclude: Option<&str>) -> bool {
        let label = label.trim();
        if label.is_empty()
            || crate::nodes::registered_nodes()
                .iter()
                .any(|d| d.label == label)
            || library::entries().iter().any(|e| e.label == label)
        {
            return false;
        }
        self.project
            .definitions
            .iter()
            .all(|(key, def)| Some(key.as_str()) == exclude || def.label.as_deref() != Some(label))
    }

    /// Delete a group's definition. Refused while any group node in the project
    /// still instances it, and for the root or a library definition.
    pub fn delete_definition(&mut self, definition_ref: &str) {
        if definition_ref == ROOT_ID
            || is_library_ref(definition_ref)
            || !self.project.definitions.contains_key(definition_ref)
            || self
                .project
                .definitions
                .values()
                .any(|doc| doc.group_refs().any(|r| r == definition_ref))
        {
            return;
        }
        self.project.definitions.shift_remove(definition_ref);
        self.changed();
    }

    /// Adds a user group under a key nothing has yet, for instances to be added
    /// to. A no-op for the root, a library key or a key the project holds.
    pub fn add_definition(&mut self, definition_ref: &str, definition: GraphDocument) {
        if definition_ref == ROOT_ID
            || is_library_ref(definition_ref)
            || self.project.definitions.contains_key(definition_ref)
        {
            return;
        }
        self.project
            .definitions
            .insert(definition_ref.to_owned(), definition);
        self.changed();
    }

    /// Replaces a user group's definition with `next`, keeping the key, so every
    /// instance of the group shows the new definition. A no-op when the key isn't
    /// a user group, or when `next` would hold the group, directly or through others.
    pub fn replace_definition(&mut self, definition_ref: &str, next: GraphDocument) {
        if definition_ref == ROOT_ID
            || is_library_ref(definition_ref)
            || !self.project.definitions.contains_key(definition_ref)
            || self.holds_group(&next, definition_ref)
        {
            return;
        }
        if let Some(doc) = self.project.definitions.get_mut(definition_ref) {
            doc.replace_content(next);
            self.changed();
        }
    }

    /// Whether `next` reaches the definition `target` through the groups it holds.
    fn holds_group(&self, next: &GraphDocument, target: &str) -> bool {
        let mut seen: FxHashSet<String> = FxHashSet::default();
        let mut stack: Vec<String> = next.group_refs().map(str::to_owned).collect();
        while let Some(current) = stack.pop() {
            if current == target {
                return true;
            }
            if !seen.insert(current.clone()) {
                continue;
            }
            if let Some(doc) = self.project.definitions.get(&current) {
                stack.extend(doc.group_refs().map(str::to_owned));
            }
        }
        false
    }

    /// Definitions no group node references, directly or through others.
    pub fn prunable_refs(&self) -> Vec<String> {
        let mut used: FxHashSet<String> = FxHashSet::default();
        let mut stack = vec![ROOT_ID.to_owned()];
        while let Some(current) = stack.pop() {
            if let Some(doc) = self.project.document(&current) {
                for r in doc.group_refs() {
                    if used.insert(r.to_owned()) {
                        stack.push(r.to_owned());
                    }
                }
            }
        }
        self.project
            .definitions
            .keys()
            .filter(|k| k.as_str() != ROOT_ID && !used.contains(*k) && !is_library_ref(k))
            .cloned()
            .collect()
    }

    /// What `prune_unused_definitions` would remove, for confirming it with
    /// the user. Empty inside a locked group, where pruning isn't allowed.
    pub fn prunable_groups(&self) -> Vec<PrunableGroup> {
        if self.is_locked() {
            return Vec::new();
        }
        self.prunable_refs()
            .into_iter()
            .filter_map(|reference| {
                let def = self.project.document(&reference)?;
                Some(PrunableGroup {
                    label: def.label.clone().unwrap_or_else(|| "Group".to_owned()),
                    node_count: def.nodes().iter().filter(|n| n.side().is_none()).count(),
                    reference,
                })
            })
            .collect()
    }

    /// Removes the definitions `prunable_refs` lists, returning them. Nothing
    /// is removed inside a locked group.
    pub fn prune_unused_definitions(&mut self) -> Vec<String> {
        if self.is_locked() {
            return Vec::new();
        }
        let refs = self.prunable_refs();
        for r in &refs {
            self.project.definitions.shift_remove(r);
        }
        if !refs.is_empty() {
            self.changed();
        }
        refs
    }

    /// The label of the standard-library group a node uses a superseded version
    /// of, when a newer version of it is stored.
    pub fn outdated_library_label(&self, node_id: &str) -> Option<String> {
        let reference = self.project.resolve_node(node_id)?.definition_ref()?;
        library::outdated_label(reference)
    }

    // ── Interface ────────────────────────────────────────────────────────────

    pub(super) fn user_definition(&mut self, definition_ref: &str) -> Option<&mut GraphDocument> {
        if definition_ref == ROOT_ID || is_library_ref(definition_ref) {
            return None;
        }
        self.project.definitions.get_mut(definition_ref)
    }

    /// The document whose interface an edit changes: a group, or the root,
    /// whose inputs are the project's exposed inputs.
    fn interface_definition(&mut self, definition_ref: &str) -> Option<&mut GraphDocument> {
        if definition_ref == ROOT_ID {
            return Some(self.project.root_mut());
        }
        self.user_definition(definition_ref)
    }

    /// The root's interface takes only inputs of one fixed value type: its
    /// values are the exposed inputs' defaults, which a texture or a buffer has
    /// none of, and it has no outputs (its output node draws the frame).
    fn root_accepts(side: GroupSide, ty: &HandleType) -> bool {
        side == GroupSide::Input && matches!(ty, HandleType::Fixed(t) if t.is_value())
    }

    /// Workgroup memory stays in the compute zone it's made in, so no group's
    /// interface passes it: a group passes its value instead.
    fn crosses_boundary(ty: &HandleType) -> bool {
        matches!(ty, HandleType::Fixed(t) if t.is_shared())
    }

    /// Add an input or output to a group, named after the next free number.
    /// A variants list makes it an enum (or, for a bool, a checkbox).
    pub fn add_handle(
        &mut self,
        definition_ref: &str,
        side: GroupSide,
        ty: HandleType,
        variants: Option<Vec<EnumVariant>>,
        owner: Option<InputOwner>,
    ) -> Option<GroupHandleDef> {
        if Self::crosses_boundary(&ty) {
            return None;
        }
        let ids = self.ids.clone();
        let def = self.interface_definition(definition_ref)?;
        let handles = def.interface(side);
        let input = side == GroupSide::Input;
        let toggle = variants.is_some() && ty == HandleType::Fixed(WgslType::Bool);
        let prefix = if toggle {
            "Checkbox"
        } else if variants.is_some() {
            "Enum"
        } else if input {
            "Input"
        } else {
            "Output"
        };
        let labels: FxHashSet<&str> = handles.iter().map(|h| h.label.as_str()).collect();
        let n = (1..)
            .find(|n| !labels.contains(format!("{prefix} {n}").as_str()))
            .expect("unbounded");
        // Only an output's type can be whatever reaches it.
        let ty = if toggle {
            WgslType::Bool.into()
        } else if variants.is_some() {
            WgslType::U32.into()
        } else if input && ty.is_inferred() {
            WgslType::F32.into()
        } else {
            ty
        };
        if definition_ref == ROOT_ID && !Self::root_accepts(side, &ty) {
            return None;
        }
        let mut handle = GroupHandleDef::new(ids.next_id(), format!("{prefix} {n}"), ty);
        if input {
            handle.variants = variants;
            if let Some(owner) = owner.filter(|o| owner_exists(handles, Some(o))) {
                handle.owner = Some(owner);
            }
        }
        let mut at = handles.len();
        if let Some(owner) = &handle.owner {
            let enum_id = owner.enum_id.clone();
            let last = handles
                .iter()
                .rposition(|h| h.id == enum_id || is_under(handles, h, &enum_id, None));
            at = last.map_or(at, |l| l + 1);
        }
        def.edit_interface(side, |list| list.insert(at, handle.clone()));
        if definition_ref == ROOT_ID && !def.nodes().iter().any(|n| n.is(GROUP_INPUT)) {
            def.add_node(GraphNode::new(
                ids.next_id(),
                GROUP_INPUT,
                Point::new(-200.0, 0.0),
            ));
        }
        self.changed();
        Some(handle)
    }

    /// Add an input or output to the group a boundary node is in.
    pub fn add_boundary_handle(&mut self, node_id: &str, ty: HandleType) -> Option<GroupHandleDef> {
        let side = self.node(node_id)?.side()?;
        let reference = self.project.definition_ref_of(node_id)?.to_owned();
        self.add_handle(&reference, side, ty, None, None)
    }

    pub(super) fn update_handle(
        &mut self,
        definition_ref: &str,
        side: GroupSide,
        handle_id: &str,
        update: impl FnOnce(&mut GroupHandleDef),
    ) -> bool {
        let Some(def) = self.interface_definition(definition_ref) else {
            return false;
        };
        let edited = def.edit_interface(side, |list| {
            list.iter_mut().find(|h| h.id == handle_id).map(update)
        });
        if edited.is_none() {
            return false;
        }
        self.changed();
        true
    }

    /// Rename an input or output of a group. Rejected (returning false) when
    /// another of the same side has that label, unless the two are never
    /// shown together (inputs of different variants or types).
    pub fn set_handle_label(
        &mut self,
        definition_ref: &str,
        side: GroupSide,
        handle_id: &str,
        label: &str,
    ) -> bool {
        let label = label.trim().to_owned();
        let Some(def) = self.project.document(definition_ref) else {
            return false;
        };
        let handles = def.interface(side);
        let Some(handle) = handles.iter().find(|h| h.id == handle_id) else {
            return false;
        };
        let taken = handles.iter().any(|h| {
            h.id != handle_id
                && h.label == label
                && !(side == GroupSide::Input && shown_apart(handles, handle, h))
        });
        if label.is_empty() || taken {
            return false;
        }
        self.update_handle(definition_ref, side, handle_id, |h| h.label = label)
    }

    /// Retype an input or output; only a u32 stays an enum, and links that no
    /// longer fit are removed.
    pub fn set_handle_type(
        &mut self,
        definition_ref: &str,
        side: GroupSide,
        handle_id: &str,
        ty: HandleType,
    ) {
        if side == GroupSide::Input && ty.is_inferred() {
            return;
        }
        if Self::crosses_boundary(&ty) {
            return;
        }
        if definition_ref == ROOT_ID && !Self::root_accepts(side, &ty) {
            return;
        }
        let enum_owner = self
            .project
            .document(definition_ref)
            .and_then(|d| d.interface(side).iter().find(|h| h.id == handle_id))
            .and_then(|h| h.owner.clone());
        let Some(def) = self.interface_definition(definition_ref) else {
            return;
        };
        def.edit_interface(side, |list| {
            list.iter_mut().for_each(|h| {
                if h.id == handle_id {
                    h.ty = ty.clone();
                    if ty != HandleType::Fixed(WgslType::U32) {
                        h.variants = None;
                        h.variants_by = None;
                    }
                    if !matches!(ty, HandleType::Fixed(WgslType::Vec3f | WgslType::Vec4f)) {
                        h.display = None;
                    }
                    if !h.can_compile() {
                        h.compiled = None;
                    }
                } else if ty != HandleType::Fixed(WgslType::U32)
                    && h.owner.as_ref().is_some_and(|o| o.enum_id == handle_id)
                {
                    // The inputs of a former enum's variants take its place.
                    h.owner = enum_owner.clone();
                }
            })
        });
        self.changed();
        self.drop_unfit_links(definition_ref, &[handle_id.to_owned()]);
    }

    /// Drop the links of a definition's handles that no longer fit their types:
    /// inside the definition on its Group Input and Output nodes, and on every
    /// instance of it.
    fn drop_unfit_links(&mut self, definition_ref: &str, handles: &[String]) {
        if handles.is_empty() {
            return;
        }
        let keys: Vec<String> = self.project.definitions.keys().cloned().collect();
        let mut dropped = false;
        for key in keys {
            let Some(doc) = self.project.document(&key) else {
                continue;
            };
            let internal = key == definition_ref;
            let instances: FxHashSet<&str> = doc
                .nodes()
                .iter()
                .filter(|n| !internal && n.definition_ref() == Some(definition_ref))
                .map(|n| n.id.as_str())
                .collect();
            let is_boundary = |id: &str| {
                doc.node(id)
                    .is_some_and(|n| n.is(GROUP_INPUT) || n.is(GROUP_OUTPUT))
            };
            let touches = |e: &GraphEdge| {
                if internal {
                    (is_boundary(&e.source) && handles.contains(&e.source_handle))
                        || (is_boundary(&e.target) && handles.contains(&e.target_handle))
                } else {
                    (instances.contains(e.target.as_str()) && handles.contains(&e.target_handle))
                        || (instances.contains(e.source.as_str())
                            && handles.contains(&e.source_handle))
                }
            };
            let unfit: FxHashSet<String> = doc
                .edges()
                .iter()
                .filter(|e| touches(e))
                .filter(|e| match (doc.node(&e.source), doc.node(&e.target)) {
                    (Some(s), Some(t)) => !self.link_fits(s, &e.source_handle, t, &e.target_handle),
                    _ => true,
                })
                .map(|e| e.id.clone())
                .collect();
            if !unfit.is_empty() {
                if let Some(doc) = self.project.definitions.get_mut(&key) {
                    doc.retain_edges(|e| !unfit.contains(&e.id));
                }
                dropped = true;
            }
        }
        if dropped {
            self.changed();
        }
    }

    /// Set what a group's input holds on group nodes until edited.
    pub fn set_handle_default(
        &mut self,
        definition_ref: &str,
        handle_id: &str,
        value: Option<InputValue>,
    ) {
        if let Some(def) = self.interface_definition(definition_ref) {
            def.edit_meta(|meta| match value {
                Some(v) => {
                    meta.defaults.insert(handle_id.to_owned(), v);
                }
                None => {
                    meta.defaults.remove(handle_id);
                }
            });
            self.changed();
        }
    }

    /// Make an input an enum choosing among `variants` (it becomes a u32),
    /// or a plain input again with `None`. Inputs under removed variants go
    /// with them, and Match nodes linked to it follow.
    pub fn set_handle_variants(
        &mut self,
        definition_ref: &str,
        handle_id: &str,
        variants: Option<Vec<EnumVariant>>,
    ) {
        let Some(def) = self.project.document(definition_ref) else {
            return;
        };
        let is_toggle = def.inputs.iter().any(|h| {
            h.id == handle_id && h.ty == HandleType::Fixed(WgslType::Bool) && h.variants.is_some()
        });
        if variants.is_some() && !is_toggle {
            self.set_handle_type(
                definition_ref,
                GroupSide::Input,
                handle_id,
                WgslType::U32.into(),
            );
        }
        let Some(def) = self.interface_definition(definition_ref) else {
            return;
        };
        let handles = def.inputs.clone();
        let variables = def.type_variables.clone();
        let edited = def.edit_interface(GroupSide::Input, |list| {
            let handle = list.iter_mut().find(|h| h.id == handle_id)?;
            handle.compiled = None;
            handle.variants = variants.clone();
            if variants.is_some() {
                *handle = fit_variants(handle, &variables);
            } else {
                handle.variants_by = None;
            }
            Some(())
        });
        if edited.is_none() {
            return;
        }
        // An input keeps the variants it's shown for that are left, and goes with the last.
        let kept: Vec<i64> = variants.iter().flatten().map(|v| v.value).collect();
        let orphans: Vec<String> = handles
            .iter()
            .filter(|h| {
                owner_chain(&handles, h)
                    .iter()
                    .any(|o| o.enum_id == handle_id && !o.values.iter().any(|v| kept.contains(v)))
            })
            .map(|h| h.id.clone())
            .collect();
        if let Some(def) = self.interface_definition(definition_ref) {
            def.edit_interface(GroupSide::Input, |list| {
                for h in list.iter_mut() {
                    if let Some(owner) = h.owner.as_mut().filter(|o| o.enum_id == handle_id) {
                        owner.values.retain(|v| kept.contains(v));
                    }
                }
            });
        }
        self.changed();
        if !orphans.is_empty() {
            self.remove_handles(definition_ref, GroupSide::Input, &orphans);
        }
    }

    /// Make an input a checkbox: a bool compiled into the shader.
    pub fn toggle_variants() -> Vec<EnumVariant> {
        toggle_variants()
    }

    pub fn remove_handle(&mut self, definition_ref: &str, side: GroupSide, handle_id: &str) {
        let Some(def) = self.project.document(definition_ref) else {
            return;
        };
        let handles = def.interface(side);
        if !handles.iter().any(|h| h.id == handle_id) {
            return;
        }
        let mut ids = vec![handle_id.to_owned()];
        ids.extend(
            handles
                .iter()
                .filter(|h| is_under(handles, h, handle_id, None))
                .map(|h| h.id.clone()),
        );
        self.remove_handles(definition_ref, side, &ids);
    }

    pub(super) fn remove_handles(&mut self, definition_ref: &str, side: GroupSide, ids: &[String]) {
        let Some(def) = self.interface_definition(definition_ref) else {
            return;
        };
        def.edit_interface(side, |list| list.retain(|h| !ids.contains(&h.id)));
        if side == GroupSide::Input {
            def.edit_meta(|meta| meta.defaults.retain(|id, _| !ids.contains(id)));
        }
        // The links to them on every boundary node of that side.
        let boundary: FxHashSet<String> = def
            .nodes()
            .iter()
            .filter(|n| n.side() == Some(side))
            .map(|n| n.id.clone())
            .collect();
        def.retain_edges(|e| {
            !((boundary.contains(&e.source) && ids.contains(&e.source_handle))
                || (boundary.contains(&e.target) && ids.contains(&e.target_handle)))
        });
        // And the links of every instance: the handles no longer exist there.
        for key in self.keys_with_instances(definition_ref) {
            let Some(doc) = self.project.definitions.get_mut(&key) else {
                continue;
            };
            let instances: FxHashSet<String> = doc
                .nodes()
                .iter()
                .filter(|n| n.definition_ref() == Some(definition_ref))
                .map(|n| n.id.clone())
                .collect();
            doc.retain_edges(|e| {
                !((instances.contains(&e.source) && ids.contains(&e.source_handle))
                    || (instances.contains(&e.target) && ids.contains(&e.target_handle)))
            });
        }
        self.changed();
    }

    // ── Type variables ───────────────────────────────────────────────────────

    /// Add a type variable to a group, named after the next free letter from T.
    pub fn add_type_variable(
        &mut self,
        definition_ref: &str,
        types: &[WgslType],
    ) -> Option<TypeVariable> {
        if types.is_empty() {
            return None;
        }
        let ids = self.ids.clone();
        let def = self.user_definition(definition_ref)?;
        let name = "TUVWXYZABCDEFGHIJKLMNOPQRS"
            .chars()
            .map(String::from)
            .find(|n| !def.type_variables.iter().any(|v| &v.name == n))
            .unwrap_or_else(|| format!("T{}", def.type_variables.len() + 1));
        // The key is the name in lower case, as group text names a variable, so the text reads back to it.
        let variable = TypeVariable {
            id: ids.next_id(),
            key: Some(name.to_lowercase()),
            name,
            types: types.to_vec(),
        };
        def.edit_meta(|meta| meta.type_variables.push(variable.clone()));
        self.changed();
        Some(variable)
    }

    /// Change a variable's name and the types it may take. Group nodes
    /// forcing a type it no longer has go back to inferring it; sockets keep
    /// the variable, and links that no longer fit are dropped.
    pub fn set_type_variable(
        &mut self,
        definition_ref: &str,
        variable_id: &str,
        name: Option<&str>,
        types: Option<&[WgslType]>,
    ) {
        let types = types.filter(|t| !t.is_empty());
        let Some(def) = self.user_definition(definition_ref) else {
            return;
        };
        if !def.type_variables.iter().any(|v| v.id == variable_id) {
            return;
        }
        let renamed = name
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_owned);
        def.edit_meta(|meta| {
            if let Some(variable) = meta.type_variables.iter_mut().find(|v| v.id == variable_id) {
                if let Some(name) = renamed {
                    variable.key = Some(name.to_lowercase());
                    variable.name = name;
                }
                if let Some(types) = types {
                    variable.types = types.to_vec();
                }
            }
        });
        if types.is_some() {
            fit_type_owners(def);
        }
        let handles = self.handles_of_variable(definition_ref, variable_id);
        if let Some(types) = types {
            for key in self.keys_with_instances(definition_ref) {
                let Some(doc) = self.project.definitions.get_mut(&key) else {
                    continue;
                };
                doc.edit_nodes_where(
                    |n| n.definition_ref() == Some(definition_ref),
                    |node| {
                        if node
                            .data
                            .types
                            .get(variable_id)
                            .is_some_and(|t| !types.contains(t))
                        {
                            node.data.types.remove(variable_id);
                        }
                    },
                );
            }
        }
        self.changed();
        if types.is_some() {
            self.drop_unfit_links(definition_ref, &handles);
        }
    }

    fn handles_of_variable(&self, definition_ref: &str, variable_id: &str) -> Vec<String> {
        self.project
            .document(definition_ref)
            .map_or_else(Vec::new, |d| {
                d.inputs
                    .iter()
                    .chain(&d.outputs)
                    .filter(|h| h.ty.variable() == Some(variable_id))
                    .map(|h| h.id.clone())
                    .collect()
            })
    }

    /// Remove a variable; the sockets using it take its first type.
    pub fn remove_type_variable(&mut self, definition_ref: &str, variable_id: &str) {
        let Some(def) = self.user_definition(definition_ref) else {
            return;
        };
        let Some(variable) = def
            .type_variables
            .iter()
            .find(|v| v.id == variable_id)
            .cloned()
        else {
            return;
        };
        let fixed = variable.types.first().copied().unwrap_or(WgslType::F32);
        let is_variable = |ty: &HandleType| ty.variable() == Some(variable_id);
        let items_of: Vec<String> = def
            .nodes()
            .iter()
            .filter(|n| n.data.items.iter().flatten().any(|i| is_variable(&i.ty)))
            .map(|n| n.id.clone())
            .collect();
        for id in items_of {
            def.edit_node(&id, |node| {
                for item in node.data.items.iter_mut().flatten() {
                    if is_variable(&item.ty) {
                        item.ty = HandleType::Fixed(fixed);
                    }
                }
            });
        }
        def.edit_meta(|meta| {
            for h in meta.inputs.iter_mut().chain(meta.outputs.iter_mut()) {
                if is_variable(&h.ty) {
                    h.ty = HandleType::Fixed(fixed);
                }
            }
            meta.type_variables.retain(|v| v.id != variable_id);
        });
        fit_type_owners(def);
        for key in self.keys_with_instances(definition_ref) {
            let Some(doc) = self.project.definitions.get_mut(&key) else {
                continue;
            };
            doc.edit_nodes_where(
                |n| n.definition_ref() == Some(definition_ref),
                |node| {
                    node.data.types.remove(variable_id);
                },
            );
        }
        self.changed();
    }

    /// Pick the type a group node gives one of its definition's variables, or
    /// let links infer it with `None`.
    pub fn set_variable_type(&mut self, node_id: &str, variable_id: &str, ty: Option<WgslType>) {
        self.update_node_data(node_id, |data| match ty {
            Some(t) => {
                data.types.insert(variable_id.to_owned(), t);
            }
            None => {
                data.types.remove(variable_id);
            }
        });
    }

    /// Copies the definition of the group node (anywhere in the project) into
    /// a new, unlocked definition, and points the node at the copy. Returns
    /// the copy's definition ref.
    pub fn deep_clone_group(&mut self, node_id: &str) -> Option<String> {
        let holder = self.project.definition_ref_of(node_id)?.to_owned();
        let source_ref = self
            .project
            .document(&holder)?
            .node(node_id)?
            .definition_ref()?
            .to_owned();
        let source = self.project.document(&source_ref)?.clone();
        let reference = self.next_id();
        let (nodes, edges, _) =
            clone_subgraph(source.nodes(), source.edges(), Point::default(), &self.ids);
        let mut copy = GraphDocument::from_parts(nodes, edges);
        copy.label = Some(self.unique_copy_label(source.label.as_deref()));
        copy.type_variables = source.type_variables;
        copy.inputs = source.inputs;
        copy.outputs = source.outputs;
        copy.defaults = source.defaults;
        self.project.definitions.insert(reference.clone(), copy);
        self.project
            .definitions
            .get_mut(&holder)?
            .edit_node(node_id, |node| {
                node.group = Some(GroupRef {
                    definition_ref: reference.clone(),
                    locked: false,
                });
            })?;
        self.changed();
        Some(reference)
    }

    /// "<label> - Copy", then "<label> - Copy 2", ... whichever no library or
    /// user group has yet.
    pub(super) fn unique_copy_label(&self, source: Option<&str>) -> String {
        let Some(source) = source.filter(|s| !s.is_empty()) else {
            return "Group".to_owned();
        };
        let used: FxHashSet<&str> = library::entries()
            .iter()
            .map(|e| e.label.as_str())
            .chain(
                self.project
                    .definitions
                    .values()
                    .filter_map(|d| d.label.as_deref()),
            )
            .collect();
        let base = format!("{source} - Copy");
        if !used.contains(base.as_str()) {
            return base;
        }
        let mut n = 2;
        loop {
            let label = format!("{base} {n}");
            if !used.contains(label.as_str()) {
                return label;
            }
            n += 1;
        }
    }
}
