//! Type inference: every node's input and output types, resolved from what is
//! linked to it, what the user forced and what a group's type variables are
//! bound to.

use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

use super::descriptors::{NodeDescriptor, NodeInputDef, NodeOutputDef, input_family_key};
use super::node_data::{NodeData, TypeBindings, TypeVariable, bound_type};
use super::values::{WgslType, highest_type};
use crate::enums::available_variants;
use crate::graph::{
    GROUP_INPUT, GROUP_OUTPUT, GraphEdge, GraphNode, GraphProject, NODE_GROUP, ROOT_ID,
};
use crate::nodes::{
    BUFFER_INPUT, READ_BUFFER, SHARE_VALUE, SHARED_HANDLE, WORKGROUP_READ, WORKGROUP_SHARE,
    build_group_types_descriptor, resolve_descriptor,
};
use crate::types::InputControl;
use crate::zones::{
    inferred_item_family, is_inferred_item, is_zone_input, is_zone_node_type, is_zone_output,
    paired_input, paired_output_id, zone_items,
};

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedNodeTypes {
    pub input_types: BTreeMap<String, WgslType>,
    pub output_type: WgslType,
    pub resolved_inputs: Vec<NodeInputDef>,
    pub resolved_outputs: Vec<NodeOutputDef>,
    /// On a group node: the types its definition's variables take for it.
    pub bindings: Option<TypeBindings>,
    /// `resolved_outputs`' value types by id, made when first asked for.
    output_types: LazyOutputTypes,
}

/// The value types of a node's outputs by id. It is what `resolved_outputs` says, so it takes no
/// part in comparing or showing a node's types.
#[derive(Clone, Default)]
struct LazyOutputTypes(std::cell::OnceCell<BTreeMap<String, WgslType>>);

impl PartialEq for LazyOutputTypes {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl std::fmt::Debug for LazyOutputTypes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("..")
    }
}

impl ResolvedNodeTypes {
    /// The value type of each output, by id.
    pub fn output_types(&self) -> &BTreeMap<String, WgslType> {
        self.output_types.0.get_or_init(|| {
            self.resolved_outputs
                .iter()
                .map(|o| (o.id.clone(), o.ty.value_type()))
                .collect()
        })
    }

    /// The placeholder for a node read through its own cycle of links.
    fn unresolved() -> Self {
        Self {
            input_types: BTreeMap::new(),
            output_type: WgslType::F32,
            resolved_inputs: Vec::new(),
            resolved_outputs: Vec::new(),
            bindings: None,
            output_types: LazyOutputTypes::default(),
        }
    }

    pub fn input_type(&self, id: &str) -> Option<WgslType> {
        self.input_types.get(id).copied()
    }

    pub fn output_handle_type(&self, id: &str) -> WgslType {
        self.resolved_outputs
            .iter()
            .find(|o| o.id == id)
            .map_or(self.output_type, |o| o.ty)
    }
}

/// Every variable's type: the bound one, or its first.
pub fn complete_bindings(variables: &[TypeVariable], bindings: &TypeBindings) -> TypeBindings {
    variables
        .iter()
        .map(|v| {
            let ty = bindings
                .get(&v.id)
                .copied()
                .or_else(|| v.types.first().copied())
                .unwrap_or(WgslType::F32);
            (v.id.clone(), ty)
        })
        .collect()
}

/// Resolves and memoises every node's types across the project's documents.
///
/// Results are memoised by node and by the bindings of the node's document's
/// variables, all of them bound: a group instance resolves its definition's
/// nodes with the bindings it was entered through, so each path's types are
/// their own entry. Edits drop the entries they can change with `invalidate`.
/// Every entry is for one project state; a clone starts with a copy, which
/// then changes independently of the original.
#[derive(Default)]
pub struct TypeResolver {
    state: RefCell<ResolverState>,
}

#[derive(Default)]
struct ResolverState {
    /// By node id, then by bindings key, so a hit allocates nothing.
    cache: FxHashMap<String, FxHashMap<Vec<WgslType>, Rc<ResolvedNodeTypes>>>,
    /// The (node id, bindings key) pairs being resolved, so a cycle of links ends.
    active: FxHashSet<(String, Vec<WgslType>)>,
}

impl Clone for TypeResolver {
    fn clone(&self) -> Self {
        Self {
            state: RefCell::new(ResolverState {
                cache: self.state.borrow().cache.clone(),
                active: FxHashSet::default(),
            }),
        }
    }
}

impl TypeResolver {
    pub fn new() -> Self {
        Self::default()
    }

    /// How many (node, bindings) results are cached.
    pub fn len(&self) -> usize {
        self.state.borrow().cache.values().map(FxHashMap::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Forget every node's types.
    pub fn clear(&self) {
        self.state.borrow_mut().cache.clear();
    }

    /// Forgets the types of exactly these node ids. The nodes they feed keep theirs.
    pub fn forget_nodes<'a>(&self, node_ids: impl IntoIterator<Item = &'a str>) {
        let mut state = self.state.borrow_mut();
        for id in node_ids {
            state.cache.remove(id);
        }
    }

    fn variables<'a>(project: &'a GraphProject, node_id: &str) -> &'a [TypeVariable] {
        project
            .document_of(node_id)
            .map_or(&[], |d| d.type_variables.as_slice())
    }

    fn key(project: &GraphProject, node_id: &str, bindings: &TypeBindings) -> Vec<WgslType> {
        Self::variables(project, node_id)
            .iter()
            .map(|v| {
                bindings
                    .get(&v.id)
                    .copied()
                    .or_else(|| v.types.first().copied())
                    .unwrap_or(WgslType::F32)
            })
            .collect()
    }

    fn cached(&self, node_id: &str, key: &[WgslType]) -> Option<Rc<ResolvedNodeTypes>> {
        self.state.borrow().cache.get(node_id)?.get(key).cloned()
    }

    /// A node's types, memoised. Its upstream nodes are resolved first, in an
    /// explicit walk, so the recursion this starts stays one node deep however
    /// long the chain of links behind it.
    pub fn resolve(
        &self,
        project: &GraphProject,
        node: &GraphNode,
        bindings: &TypeBindings,
    ) -> Rc<ResolvedNodeTypes> {
        let key = Self::key(project, &node.id, bindings);
        if let Some(found) = self.cached(&node.id, &key) {
            return found;
        }
        let entry = (node.id.clone(), key.clone());
        if !self.state.borrow_mut().active.insert(entry.clone()) {
            // A cycle of links has no types to read from itself.
            return Rc::new(ResolvedNodeTypes::unresolved());
        }
        self.resolve_upstream(project, node, bindings);
        let result = Rc::new(self.resolve_with(project, node, &node.data, bindings));
        let mut state = self.state.borrow_mut();
        state.active.remove(&entry);
        state
            .cache
            .entry(node.id.clone())
            .or_default()
            .insert(key, result.clone());
        result
    }

    /// Resolves every node `root` reads, sources before what reads them.
    fn resolve_upstream(&self, project: &GraphProject, root: &GraphNode, bindings: &TypeBindings) {
        struct Walk<'p> {
            node: Option<&'p GraphNode>,
            dependencies: Vec<&'p GraphNode>,
            next: usize,
        }
        let mut seen: FxHashSet<String> = FxHashSet::from_iter([root.id.clone()]);
        let mut stack = vec![Walk {
            node: None,
            dependencies: dependencies(project, root),
            next: 0,
        }];
        while let Some(top) = stack.last_mut() {
            if let Some(&dependency) = top.dependencies.get(top.next) {
                top.next += 1;
                if seen.insert(dependency.id.clone())
                    && self
                        .cached(
                            &dependency.id,
                            &Self::key(project, &dependency.id, bindings),
                        )
                        .is_none()
                {
                    stack.push(Walk {
                        node: Some(dependency),
                        dependencies: dependencies(project, dependency),
                        next: 0,
                    });
                }
                continue;
            }
            if let Some(Walk {
                node: Some(done), ..
            }) = stack.pop()
            {
                self.resolve(project, done, bindings);
            }
        }
    }

    /// Resolve types for a node as if it held `data`, bypassing the cache:
    /// e.g. to see what its links infer without the user's type overrides.
    pub fn resolve_with(
        &self,
        project: &GraphProject,
        node: &GraphNode,
        data: &NodeData,
        bindings: &TypeBindings,
    ) -> ResolvedNodeTypes {
        let descriptor = resolve_descriptor(node, project);
        let incoming: Vec<&GraphEdge> = project
            .document_of(&node.id)
            .map_or_else(Vec::new, |d| d.edges_into(&node.id).collect());
        let env = Env {
            resolver: self,
            project,
        };
        env.resolve_node(node, &descriptor, &incoming, data, bindings)
    }

    /// The types of a node that isn't in the project, as its data gives them and
    /// with nothing linked to it: a probe for what adding it would offer. A group
    /// node's descriptor leaves out the analyses of its definition that types
    /// don't read.
    pub fn resolve_probe(&self, project: &GraphProject, node: &GraphNode) -> ResolvedNodeTypes {
        let descriptor = if node.is(NODE_GROUP) {
            Arc::new(build_group_types_descriptor(node, project))
        } else {
            resolve_descriptor(node, project)
        };
        let env = Env {
            resolver: self,
            project,
        };
        env.resolve_node(node, &descriptor, &[], &node.data, &TypeBindings::new())
    }

    /// The type of an edge's source handle.
    pub fn infer_handle_type(
        &self,
        project: &GraphProject,
        source: &str,
        handle: &str,
        bindings: &TypeBindings,
    ) -> WgslType {
        project.resolve_node(source).map_or(WgslType::F32, |node| {
            self.resolve(project, node, bindings)
                .output_handle_type(handle)
        })
    }

    /// Forgets the types of `node_ids` and of what can change with them: the
    /// nodes they link to, a Repeat Input's Repeat Output (and back), and the
    /// group nodes instancing a definition that holds one of them. Ids no longer
    /// in the project are forgotten too. Returns the ids forgotten.
    pub fn invalidate(&self, project: &GraphProject, node_ids: &[&str]) -> BTreeSet<String> {
        let mut pending: Vec<String> = node_ids.iter().map(|id| (*id).to_owned()).collect();
        let mut invalidated = BTreeSet::new();
        let mut groups_seen: FxHashSet<String> = FxHashSet::default();
        while let Some(id) = pending.pop() {
            let Some(node) = project.resolve_node(&id) else {
                self.forget(&id);
                continue;
            };
            if !invalidated.insert(id.clone()) {
                continue;
            }
            self.forget(&id);
            if let Some(doc) = project.document_of(&id) {
                pending.extend(doc.edges_from(&id).map(|e| e.target.clone()));
            }
            if let Some(paired) = paired_of(project, node) {
                pending.push(paired);
            }
            // Nothing instances the root, so its nodes need no scan of every group node.
            if let Some(reference) = project.definition_ref_of(&id)
                && reference != ROOT_ID
                && groups_seen.insert(reference.to_owned())
            {
                pending.extend(instances_of(project, reference));
            }
        }
        invalidated
    }

    fn forget(&self, node_id: &str) {
        self.state.borrow_mut().cache.remove(node_id);
    }

    /// The types of every node of the document `document`, under `bindings`,
    /// in the document's node order.
    pub fn compute_all(
        &self,
        project: &GraphProject,
        document: &str,
        bindings: &TypeBindings,
    ) -> Vec<(String, Rc<ResolvedNodeTypes>)> {
        let Some(doc) = project.document(document) else {
            return Vec::new();
        };
        doc.nodes()
            .iter()
            .map(|node| (node.id.clone(), self.resolve(project, node, bindings)))
            .collect()
    }
}

/// The nodes whose types `node` is read with: its links' sources, and a zone
/// output's input. Under the same bindings, which a group's own nodes share.
fn dependencies<'p>(project: &'p GraphProject, node: &GraphNode) -> Vec<&'p GraphNode> {
    let Some(doc) = project.document_of(&node.id) else {
        return Vec::new();
    };
    let mut found: Vec<&'p GraphNode> = doc
        .edges_into(&node.id)
        .filter_map(|e| project.resolve_node(&e.source))
        .collect();
    if is_zone_output(&node.node_type) {
        found.extend(paired_input(doc.nodes(), &node.id));
    }
    found
}

/// The node whose types depend on `node`'s beyond its links: a zone's partner.
fn paired_of(project: &GraphProject, node: &GraphNode) -> Option<String> {
    if is_zone_input(&node.node_type) {
        return paired_output_id(node).map(str::to_owned);
    }
    if is_zone_output(&node.node_type) {
        let doc = project.document_of(&node.id)?;
        return paired_input(doc.nodes(), &node.id).map(|n| n.id.clone());
    }
    None
}

/// The group nodes, in every document, that run the definition `reference`.
fn instances_of(project: &GraphProject, reference: &str) -> Vec<String> {
    project
        .definitions
        .values()
        .flat_map(|doc| doc.nodes())
        .filter(|n| n.is(NODE_GROUP) && n.definition_ref() == Some(reference))
        .map(|n| n.id.clone())
        .collect()
}

struct Env<'a> {
    resolver: &'a TypeResolver,
    project: &'a GraphProject,
}

impl Env<'_> {
    fn resolve_node(
        &self,
        node: &GraphNode,
        descriptor: &NodeDescriptor,
        incoming: &[&GraphEdge],
        data: &NodeData,
        bindings: &TypeBindings,
    ) -> ResolvedNodeTypes {
        if node.is(GROUP_INPUT) || node.is(GROUP_OUTPUT) {
            let doc = self.project.document_of(&node.id);
            let variables = doc.map_or(&[][..], |d| d.type_variables.as_slice());
            let bound = complete_bindings(variables, bindings);
            if node.is(GROUP_OUTPUT) {
                // The variables' families are forced to their bound types.
                let mut forced = data.clone();
                forced
                    .types
                    .extend(bound.iter().map(|(k, v)| (k.clone(), *v)));
                return self.resolve_regular(descriptor, incoming, &forced, &bound);
            }
            let mut resolved = self.resolve_regular(descriptor, incoming, data, &bound);
            resolved.resolved_outputs = doc.map_or_else(Vec::new, |d| {
                d.inputs
                    .iter()
                    .map(|h| {
                        NodeOutputDef::new(
                            h.id.clone(),
                            h.label.clone(),
                            bound_type(&h.ty, variables, &bound).unwrap_or(WgslType::F32),
                        )
                    })
                    .collect()
            });
            return resolved;
        }
        if is_zone_node_type(&node.node_type) {
            return self.resolve_zone(node, descriptor, incoming, data, bindings);
        }
        let resolved = self.resolve_regular(descriptor, incoming, data, bindings);
        if node.is(NODE_GROUP) {
            self.resolve_group(node, resolved)
        } else if node.is(WORKGROUP_READ) {
            self.resolve_read(resolved, incoming, bindings)
        } else if node.is(READ_BUFFER) {
            resolve_buffer_read(resolved)
        } else {
            resolved
        }
    }

    /// A Workgroup Read's value has the type of the Share it reads: its value input, as resolved there.
    fn resolve_read(
        &self,
        mut resolved: ResolvedNodeTypes,
        incoming: &[&GraphEdge],
        bindings: &TypeBindings,
    ) -> ResolvedNodeTypes {
        let shared = incoming
            .iter()
            .find(|e| e.target_handle == SHARED_HANDLE)
            .and_then(|e| self.project.resolve_node(&e.source))
            .filter(|n| n.is(WORKGROUP_SHARE));
        let ty = shared
            .map(|share| self.resolver.resolve(self.project, share, bindings))
            .and_then(|types| types.input_type(SHARE_VALUE))
            .unwrap_or(WgslType::F32);
        for output in &mut resolved.resolved_outputs {
            output.ty = ty;
        }
        resolved.output_type = ty;
        resolved
    }

    /// A zone input or output: items typed by a variable take its bound type,
    /// and each item's output carries its input's type. An inferred item takes
    /// the type of its initial value on the zone input, which the zone
    /// output's sockets are forced to: its next value would make the type
    /// depend on itself, through the loop.
    fn resolve_zone(
        &self,
        node: &GraphNode,
        descriptor: &NodeDescriptor,
        incoming: &[&GraphEdge],
        data: &NodeData,
        bindings: &TypeBindings,
    ) -> ResolvedNodeTypes {
        let doc = self.project.document_of(&node.id);
        let variables = doc.map_or(&[][..], |d| d.type_variables.as_slice());
        let bound = complete_bindings(variables, bindings);
        let mut types: BTreeMap<String, WgslType> = data.types.clone();
        types.extend(bound.iter().map(|(k, v)| (k.clone(), *v)));
        if is_zone_input(&node.node_type) {
            let linked: FxHashSet<&str> =
                incoming.iter().map(|e| e.target_handle.as_str()).collect();
            let output = paired_output_id(node).and_then(|id| self.project.resolve_node(id));
            for item in zone_items(output) {
                if is_inferred_item(&item) && linked.contains(item.id.as_str()) {
                    types.remove(&inferred_item_family(&item.id));
                }
            }
        } else if let Some(doc) = doc
            && let Some(input) = paired_input(doc.nodes(), &node.id)
        {
            let paired = self.resolver.resolve(self.project, input, bindings);
            for item in zone_items(Some(node)) {
                if let (true, Some(ty)) = (is_inferred_item(&item), paired.input_type(&item.id)) {
                    types.insert(inferred_item_family(&item.id), ty);
                }
            }
        }
        let mut data = data.clone();
        data.types = types;
        let mut resolved = self.resolve_regular(descriptor, incoming, &data, bindings);
        // A texture item's values are colours, its outputs textures; a buffer
        // item's values are its elements.
        for output in &mut resolved.resolved_outputs {
            if output.ty.is_resource() {
                continue;
            }
            if let Some(ty) = resolved.input_types.get(&output.id) {
                output.ty = *ty;
            }
        }
        resolved
    }

    /// A group node's variables and outputs, from its resolved inputs: a
    /// variable takes the type of its sockets' family (forced on the node or
    /// inferred from links), or the one picked on the node when it has no
    /// input socket.
    fn resolve_group(
        &self,
        node: &GraphNode,
        mut resolved: ResolvedNodeTypes,
    ) -> ResolvedNodeTypes {
        let Some(def) = node.definition_ref().and_then(|r| self.project.document(r)) else {
            return resolved;
        };
        let mut bindings = TypeBindings::new();
        for variable in &def.type_variables {
            let socket = resolved
                .resolved_inputs
                .iter()
                .find(|i| i.family.as_deref() == Some(&variable.id));
            let ty = match socket {
                Some(socket) => resolved.input_types.get(&socket.id).copied(),
                None => node.data.types.get(&variable.id).copied(),
            };
            let ty = ty
                .filter(|t| !t.is_texture() && variable.types.contains(t))
                .or_else(|| variable.types.first().copied())
                .unwrap_or(WgslType::F32);
            bindings.insert(variable.id.clone(), ty);
        }
        // An inferred output takes the type of what reaches it, on the Group
        // Output node it's linked on.
        let inner_type = |handle: &str| -> Option<WgslType> {
            let work_out = || {
                let output = def.output_node_of(handle)?;
                self.resolver
                    .resolve(self.project, output, &bindings)
                    .input_type(handle)
            };
            let reference = node.definition_ref()?;
            match self.project.definitions.facts_of(reference) {
                Some(facts) => {
                    let key = complete_bindings(&def.type_variables, &bindings)
                        .into_values()
                        .collect();
                    facts.inferred_output(key, handle, work_out, || {
                        self.project.definitions.calls_only_the_library(reference)
                    })
                }
                None => work_out(),
            }
        };
        resolved.resolved_outputs = def
            .outputs
            .iter()
            .map(|h| {
                let ty = bound_type(&h.ty, &def.type_variables, &bindings)
                    .or_else(|| inner_type(&h.id))
                    .unwrap_or(WgslType::F32);
                NodeOutputDef::new(h.id.clone(), h.label.clone(), ty)
            })
            .collect();
        // Enums offer the variants their types have.
        for input in &mut resolved.resolved_inputs {
            let handle = def.inputs.iter().find(|h| h.id == input.id);
            if let (Some(InputControl::Enum { variants }), Some(handle)) =
                (&mut input.control, handle)
            {
                *variants = available_variants(handle, &bindings);
            }
        }
        resolved.bindings = Some(bindings);
        resolved
    }

    fn source_handle_type(&self, edge: &GraphEdge, bindings: &TypeBindings) -> Option<WgslType> {
        let source = self.project.resolve_node(&edge.source)?;
        let resolved = self.resolver.resolve(self.project, source, bindings);
        resolved
            .resolved_outputs
            .iter()
            .find(|o| o.id == edge.source_handle)
            .map(|o| o.ty)
    }

    /// The standard type resolution for non-boundary nodes.
    fn resolve_regular(
        &self,
        descriptor: &NodeDescriptor,
        incoming: &[&GraphEdge],
        data: &NodeData,
        bindings: &TypeBindings,
    ) -> ResolvedNodeTypes {
        let overrides = &data.types;

        // Phase 0: a user-selected output type (typeFamily nodes such as
        // "declare") decides which inputs are active.
        let family_output_type = descriptor.type_family.as_ref().map(|family| {
            overrides
                .get(&family.key)
                .copied()
                .filter(|t| !t.is_texture())
                .or_else(|| family.types.first().copied())
                .unwrap_or(WgslType::F32)
        });
        let active_inputs: Vec<NodeInputDef> =
            match (family_output_type, &descriptor.resolve_inputs) {
                (Some(ty), Some(resolve)) => resolve(ty, data),
                _ => descriptor.inputs.clone(),
            };
        let family_of: FxHashMap<&str, String> = active_inputs
            .iter()
            .map(|i| (i.id.as_str(), input_family_key(i, &active_inputs)))
            .collect();
        let family = |input: &NodeInputDef| family_of[input.id.as_str()].clone();

        // Links from outputs their source doesn't have with these bindings don't count.
        let mut linked: FxHashMap<String, Vec<WgslType>> = FxHashMap::default();
        let mut source_types_of = |input_id: &str| -> Vec<WgslType> {
            linked
                .entry(input_id.to_owned())
                .or_insert_with(|| {
                    incoming
                        .iter()
                        .filter(|e| e.target_handle == input_id)
                        .filter_map(|e| self.source_handle_type(e, bindings))
                        .collect()
                })
                .clone()
        };

        // Phase 1: infer each input independently.
        let mut raw: FxHashMap<String, WgslType> = FxHashMap::default();
        for input in &active_inputs {
            let ty = if let Some(forced) = overrides.get(&family(input)) {
                *forced
            } else {
                let sources = if input.types.len() == 1 {
                    Vec::new()
                } else {
                    source_types_of(&input.id)
                };
                if sources.is_empty() {
                    input.default_type()
                } else {
                    highest_type(&sources, &input.types)
                }
            };
            raw.insert(input.id.clone(), ty);
        }

        // Phase 2: join every input of a family. Unconnected inputs only count
        // when the family is overridden, so a lone i32 source isn't widened to
        // f32 by its unconnected (default-typed) siblings.
        let mut candidates: Vec<(String, Vec<WgslType>, Vec<WgslType>)> = Vec::new();
        for input in &active_inputs {
            let key = family(input);
            let at = candidates
                .iter()
                .position(|(k, ..)| *k == key)
                .unwrap_or_else(|| {
                    candidates.push((key.clone(), input.types.clone(), Vec::new()));
                    candidates.len() - 1
                });
            let connected = if input.types.len() == 1 {
                incoming.iter().any(|e| e.target_handle == input.id)
            } else {
                !source_types_of(&input.id).is_empty()
            };
            if connected || overrides.contains_key(&key) {
                candidates[at].2.push(raw[&input.id]);
            }
        }
        let family_resolved: FxHashMap<String, WgslType> = candidates
            .into_iter()
            .map(|(key, types, found)| (key, highest_type(&found, &types)))
            .collect();

        // Phase 3: all inputs in the same family get the family's resolved type.
        let input_types: BTreeMap<String, WgslType> = active_inputs
            .iter()
            .map(|i| {
                (
                    i.id.clone(),
                    family_resolved
                        .get(&family(i))
                        .copied()
                        .unwrap_or(i.default_type()),
                )
            })
            .collect();

        // Phase 4: the output type, from the primary input.
        let primary = descriptor
            .primary_input
            .as_deref()
            .and_then(|id| active_inputs.iter().find(|i| i.id == id))
            .or(active_inputs.first());
        // A texture or a buffer passes through as it is (reroutes, switches): only values have callbacks.
        let representative = match primary {
            Some(p) => input_types.get(&p.id).copied().unwrap_or(p.default_type()),
            None => descriptor.outputs.first().map_or(WgslType::F32, |o| o.ty),
        };
        let value_input_types = || -> BTreeMap<String, WgslType> {
            input_types
                .iter()
                .filter(|(_, t)| t.is_value())
                .map(|(k, t)| (k.clone(), *t))
                .collect()
        };
        let output_type =
            family_output_type.unwrap_or_else(|| match &descriptor.resolve_output_type {
                Some(resolve) if representative.is_value() => {
                    resolve(representative, &value_input_types())
                }
                _ => representative,
            });

        // Phase 5: dynamic inputs and outputs. Outputs carry their concrete
        // type so downstream consumers can read per-handle types directly.
        let raw_outputs = match &descriptor.resolve_outputs {
            Some(resolve) if representative.is_value() => resolve(representative),
            _ => descriptor.outputs.clone(),
        };
        let resolved_outputs = if descriptor.static_output_types {
            raw_outputs
        } else {
            raw_outputs
                .into_iter()
                .map(|o| NodeOutputDef {
                    ty: output_type,
                    ..o
                })
                .collect()
        };
        let resolved_inputs = match (&descriptor.resolve_inputs, family_output_type) {
            (Some(resolve), None) if output_type.is_value() => resolve(output_type, data),
            _ => active_inputs,
        };
        ResolvedNodeTypes {
            input_types,
            output_type,
            resolved_inputs,
            resolved_outputs,
            bindings: None,
            output_types: LazyOutputTypes::default(),
        }
    }
}

/// The links among `edges` to sockets their nodes don't have with the types
/// `types_of` gives them: a socket that comes and goes with types may exist
/// for some instances of a generic group and not others, so its links are
/// kept but don't count.
pub fn unavailable_edges<'a>(
    edges: impl IntoIterator<Item = &'a GraphEdge>,
    types_of: impl Fn(&str) -> Option<Rc<ResolvedNodeTypes>>,
) -> FxHashSet<String> {
    edges
        .into_iter()
        .filter(|e| {
            let source_missing = types_of(&e.source)
                .is_some_and(|t| !t.resolved_outputs.iter().any(|o| o.id == e.source_handle));
            let target_missing = types_of(&e.target)
                .is_some_and(|t| !t.resolved_inputs.iter().any(|i| i.id == e.target_handle));
            source_missing || target_missing
        })
        .map(|e| e.id.clone())
        .collect()
}

/// A Read Buffer's value has its buffer's element type.
fn resolve_buffer_read(mut resolved: ResolvedNodeTypes) -> ResolvedNodeTypes {
    let ty = match resolved.input_type(BUFFER_INPUT) {
        Some(WgslType::Buffer(element)) => element.ty(),
        _ => WgslType::F32,
    };
    for output in &mut resolved.resolved_outputs {
        output.ty = ty;
    }
    resolved.output_type = ty;
    resolved
}
