//! Every problem the core can detect, as the `diagnostics` query reports them:
//! what the loader's rules reject, what each document's links, zones and
//! type variables get wrong, what codegen and naga reject, what each renderer
//! can't run, and the images whose file is missing.
//!
//! Each problem sits in a document; its `path` is that document's group path
//! from the root (the first instance the walk reaches). A document nothing
//! instances is reported at the root, as is a project-wide problem.

use std::collections::BTreeMap;

use naga::valid::{Capabilities, ValidationFlags, Validator};
use rustc_hash::FxHashSet;

use super::query_results::{DiagnosticWire, Severity};
use super::validate::{GraphIssue, project_issues};
use super::{GraphDocument, GraphModel, GraphNode, GraphProject, NODE_GROUP, ROOT_ID};
use crate::codegen::{CodegenError, CodegenGraph, ShaderOptions};
use crate::compatibility::{NodePath, Requirement, Target, of_plan};
use crate::frame::{FrameLink, FrameValueAnalysis};
use crate::nodes::live::{DEVICE_INDEX, GAMEPAD, TOUCH};
use crate::nodes::{CUSTOM_COMPUTE, resolve_descriptor};
use crate::types::{InputValue, WgslType};
use crate::zones::{
    DEFAULT_ITERATIONS, ITERATIONS_HANDLE, MAX_UNROLL_ITERATIONS, REPEAT_INPUT, enters_compute_zone,
};

/// A diagnostic under construction: the fields every source sets, then the
/// ones it knows.
fn problem(severity: Severity, code: &str, message: String, path: &[String]) -> DiagnosticWire {
    DiagnosticWire {
        severity,
        code: code.to_owned(),
        message,
        path: path.to_vec(),
        node_id: None,
        edge_id: None,
        socket: None,
        renderer: None,
    }
}

fn with_node(mut found: DiagnosticWire, node: &str) -> DiagnosticWire {
    found.node_id = Some(node.to_owned());
    found
}

/// A document the walk gives a path: the path of the first instance that
/// reaches it. `reached` is false for a document nothing in the root
/// instances, which has no instance path, so its types can't be resolved.
struct Placed {
    key: String,
    path: Vec<String>,
    reached: bool,
}

/// Each document's group path from the root, in the order the walk meets them.
/// A document is reached through the first node instancing it; documents
/// nothing instances come last, at the root and unreached.
fn document_paths(project: &GraphProject) -> Vec<Placed> {
    fn walk(
        project: &GraphProject,
        key: &str,
        path: Vec<String>,
        seen: &mut FxHashSet<String>,
        order: &mut Vec<Placed>,
    ) {
        if !seen.insert(key.to_owned()) {
            return;
        }
        order.push(Placed {
            key: key.to_owned(),
            path: path.clone(),
            reached: true,
        });
        let Some(doc) = project.document(key) else {
            return;
        };
        for node in doc.nodes() {
            if let Some(child) = node.definition_ref() {
                let mut next = path.clone();
                next.push(node.id.clone());
                walk(project, child, next, seen, order);
            }
        }
    }
    let mut seen = FxHashSet::default();
    let mut order = Vec::new();
    walk(project, ROOT_ID, Vec::new(), &mut seen, &mut order);
    let reached = seen.clone();
    for key in project.definitions.keys() {
        walk(project, key, Vec::new(), &mut seen, &mut order);
    }
    for placed in order.iter_mut().filter(|p| !reached.contains(&p.key)) {
        placed.reached = false;
    }
    order
}

/// The document and path of every instance reached from the root, one per
/// placement, as the analyses see them.
fn instance_paths(project: &GraphProject) -> Vec<(String, Vec<String>)> {
    fn walk(
        project: &GraphProject,
        key: &str,
        path: Vec<String>,
        stack: &mut Vec<String>,
        out: &mut Vec<(String, Vec<String>)>,
    ) {
        if stack.iter().any(|k| k == key) {
            return;
        }
        out.push((key.to_owned(), path.clone()));
        let Some(doc) = project.document(key) else {
            return;
        };
        stack.push(key.to_owned());
        for node in doc.nodes() {
            if let Some(child) = node.definition_ref() {
                let mut next = path.clone();
                next.push(node.id.clone());
                walk(project, child, next, stack, out);
            }
        }
        stack.pop();
    }
    let mut out = Vec::new();
    walk(project, ROOT_ID, Vec::new(), &mut Vec::new(), &mut out);
    out
}

/// The code and message of a problem the loader's rules reject.
fn issue_diagnostic(issue: &GraphIssue, paths: &BTreeMap<String, Vec<String>>) -> DiagnosticWire {
    let at = |definition: &String| paths.get(definition).cloned().unwrap_or_default();
    let root: Vec<String> = Vec::new();
    match issue {
        GraphIssue::NoRoot => problem(
            Severity::Error,
            "no-root",
            "The project has no root document.".to_owned(),
            &root,
        ),
        GraphIssue::DuplicateId { definition, id } => with_node(
            problem(
                Severity::Error,
                "duplicate-id",
                format!("The id \"{id}\" is used twice in one document."),
                &at(definition),
            ),
            id,
        ),
        GraphIssue::DuplicateAsset { id } => problem(
            Severity::Error,
            "duplicate-asset",
            format!("The asset id \"{id}\" is used by two assets."),
            &root,
        ),
        GraphIssue::NodeIdInTwoDefinitions { id, definition } => with_node(
            problem(
                Severity::Error,
                "node-id-in-two-definitions",
                format!("The node id \"{id}\" appears in two documents."),
                &at(definition),
            ),
            id,
        ),
        GraphIssue::DanglingEdge { definition, edge } => {
            let mut found = problem(
                Severity::Error,
                "dangling-edge",
                "A link's node is missing from its document.".to_owned(),
                &at(definition),
            );
            found.edge_id = Some(edge.clone());
            found
        }
        GraphIssue::EdgeCycle { definition } => problem(
            Severity::Error,
            "edge-cycle",
            "The links of this document form a cycle.".to_owned(),
            &at(definition),
        ),
        GraphIssue::ChainTooLong { definition } => problem(
            Severity::Error,
            "chain-too-long",
            "A chain of reroutes is too long.".to_owned(),
            &at(definition),
        ),
        GraphIssue::GroupCycle => problem(
            Severity::Error,
            "group-cycle",
            "A group contains itself.".to_owned(),
            &root,
        ),
        GraphIssue::GroupsTooDeep => problem(
            Severity::Error,
            "groups-too-deep",
            "Groups are nested too deeply.".to_owned(),
            &root,
        ),
        GraphIssue::TooManyGroupInstances => problem(
            Severity::Error,
            "too-many-group-instances",
            "The groups expand to too many instances: a group nested in a group multiplies the copies it makes.".to_owned(),
            &root,
        ),
        GraphIssue::RootInstance { definition } => problem(
            Severity::Error,
            "root-instance",
            "A group instances the root document.".to_owned(),
            &at(definition),
        ),
        GraphIssue::ReservedDefinition { definition } => problem(
            Severity::Error,
            "reserved-definition",
            format!("The document key \"{definition}\" is reserved."),
            &root,
        ),
        GraphIssue::UnknownNodeType {
            definition,
            node,
            node_type,
        } => with_node(
            problem(
                Severity::Error,
                "unknown-node-type",
                format!("\"{node_type}\" is not a node type."),
                &at(definition),
            ),
            node,
        ),
        GraphIssue::MissingDefinition {
            definition,
            node,
            reference,
        } => with_node(
            problem(
                Severity::Error,
                "missing-definition",
                format!("The group \"{reference}\" it instances doesn't exist."),
                &at(definition),
            ),
            node,
        ),
        GraphIssue::TooManyDefinitions => problem(
            Severity::Error,
            "too-many-definitions",
            "The project has too many documents.".to_owned(),
            &root,
        ),
        GraphIssue::TooManyNodes => problem(
            Severity::Error,
            "too-many-nodes",
            "The project has too many nodes.".to_owned(),
            &root,
        ),
        GraphIssue::InvalidSocketNames { definition, node } => with_node(
            problem(
                Severity::Error,
                "invalid-socket-names",
                "A custom node has a socket name that isn't a WGSL identifier, or repeats one."
                    .to_owned(),
                &at(definition),
            ),
            node,
        ),
        GraphIssue::SharedBoundary { definition, handle } => problem(
            Severity::Error,
            "shared-boundary",
            "A group's input or output can't be shared: workgroup memory stays in the compute zone it's made in, so a group passes its value instead.".to_owned(),
            &[at(definition), vec![handle.clone()]].concat(),
        ),
        GraphIssue::RootBuffer { definition, handle } => problem(
            Severity::Error,
            "root-buffer",
            "A project input can't be a buffer: nothing outside the project gives it one.".to_owned(),
            &[at(definition), vec![handle.clone()]].concat(),
        ),
    }
}

/// The reason a WGSL source fails naga's parser or validator, if it does.
fn wgsl_error(code: &str) -> Option<String> {
    let module = match naga::front::wgsl::parse_str(code) {
        Ok(module) => module,
        Err(error) => return Some(error.emit_to_string(code)),
    };
    Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .err()
        .map(|error| format!("{error:?}"))
}

fn target_name(target: Target) -> &'static str {
    match target {
        Target::WebGl2 => "WebGL2",
        Target::Component => "the component export",
    }
}

/// The code and the message of a renderer's incompatibility with a requirement.
fn requirement_text(requirement: &Requirement, target: Target) -> (&'static str, String) {
    let renderer = target_name(target);
    match requirement {
        Requirement::ColorTargets { count } => (
            "color-targets",
            format!("This draws into {count} colour targets; {renderer} guarantees fewer."),
        ),
        Requirement::WgslBuiltin { name } => (
            "wgsl-builtin",
            format!("This calls {name}, which {renderer} lacks."),
        ),
        Requirement::TextureSamplers => (
            "texture-samplers",
            format!(
                "This samples one texture with two samplers, which {renderer} can't do: a texture takes one sampler there."
            ),
        ),
        Requirement::EditorOnly => (
            "editor-only",
            format!("This is a developer node, which {renderer} doesn't run."),
        ),
        Requirement::Compute => (
            "compute",
            format!("This needs compute passes, which {renderer} doesn't run."),
        ),
        Requirement::CpuTier => (
            "cpu-tier",
            format!("This runs on the CPU, which {renderer} doesn't run."),
        ),
        Requirement::Audio => (
            "audio",
            format!("This reads audio, which {renderer} doesn't carry yet."),
        ),
    }
}

impl GraphModel {
    /// Every problem the core detects inside `scope` (a group path; `[]` is the
    /// whole project). `with_file` lists the assets that have a file, or is
    /// `None` when the caller can't tell, and then no file is reported missing.
    pub fn diagnostics(
        &self,
        scope: &[String],
        with_file: Option<&FxHashSet<String>>,
    ) -> Vec<DiagnosticWire> {
        self.diagnostics_where(scope, with_file, None)
    }

    /// The problems of the documents placed as `key` (its instances and their nodes and links)
    /// and the project-wide problems, without those of the documents `key` reaches: they are
    /// reported where those groups are built.
    pub fn diagnostics_of_document(&self, key: &str) -> Vec<DiagnosticWire> {
        self.diagnostics_where(&[], None, Some(key))
    }

    /// `diagnostics`, for the documents `only` names (all of them when `None`), and the
    /// project-wide problems.
    fn diagnostics_where(
        &self,
        scope: &[String],
        with_file: Option<&FxHashSet<String>>,
        only: Option<&str>,
    ) -> Vec<DiagnosticWire> {
        let wanted = |key: &str| only.is_none_or(|o| o == key);
        let documents = document_paths(&self.project);
        let paths: BTreeMap<String, Vec<String>> = documents
            .iter()
            .map(|p| (p.key.clone(), p.path.clone()))
            .collect();
        let mut found: Vec<DiagnosticWire> = project_issues(&self.project)
            .iter()
            .map(|issue| issue_diagnostic(issue, &paths))
            .collect();
        let frames = FrameValueAnalysis::of(CodegenGraph {
            project: &self.project,
            resolver: &self.resolver,
        });
        for placed in documents.iter().filter(|p| p.reached && wanted(&p.key)) {
            if let Some(doc) = self.project.document(&placed.key) {
                self.document_diagnostics(doc, &placed.path, with_file, &mut found);
            }
        }
        // Every instance is checked, as those of one group can have other settings, and a link
        // is reported at the first where it's invalid.
        let mut reported = FxHashSet::default();
        for (key, path) in instance_paths(&self.project) {
            if !wanted(&key) {
                continue;
            }
            if let Some(doc) = self.project.document(&key) {
                let mut links = Vec::new();
                self.frame_link_diagnostics(&frames, doc, &path, &mut links);
                links.retain(|link| reported.insert((key.clone(), link.edge_id.clone())));
                found.append(&mut links);
            }
        }
        for placed in documents.iter().filter(|p| !p.reached && wanted(&p.key)) {
            if let Some(doc) = self.project.document(&placed.key) {
                self.frame_link_diagnostics(&frames, doc, &placed.path, &mut found);
            }
        }
        found.extend(self.plan_diagnostics());
        found.retain(|d| d.path.starts_with(scope));
        found
    }

    /// The problems of one document, as seen from its `path`.
    fn document_diagnostics(
        &self,
        doc: &GraphDocument,
        path: &[String],
        with_file: Option<&FxHashSet<String>>,
        found: &mut Vec<DiagnosticWire>,
    ) {
        for node in doc.nodes() {
            if let Some(asset) = node.data.asset.as_deref() {
                if self.asset(asset).is_none() {
                    found.push(with_node(
                        problem(
                            Severity::Error,
                            "asset-unknown",
                            format!("The asset \"{asset}\" isn't in the project."),
                            path,
                        ),
                        &node.id,
                    ));
                } else if with_file.is_some_and(|files| !files.contains(asset)) {
                    found.push(with_node(
                        problem(
                            Severity::Warning,
                            "asset-file-missing",
                            format!("The asset \"{asset}\" has no file, so this reads a transparent image."),
                            path,
                        ),
                        &node.id,
                    ));
                }
            }
            if node.definition_ref().is_some() {
                self.unresolved_variables(doc, node, path, found);
            }
        }
        self.edge_diagnostics(doc, path, found);
        self.unroll_diagnostics(doc, path, found);
        self.device_index_diagnostics(doc, path, found);
        self.tracking_diagnostics(doc, path, found);
        let zones = self.zone_analysis(doc);
        for edge in doc.edges() {
            if zones.invalid_edges.contains(&edge.id) {
                let reason = zones
                    .reasons
                    .get(edge.id.as_str())
                    .copied()
                    .unwrap_or("it breaks a zone's rules");
                let mut link = problem(
                    Severity::Error,
                    "zone-link-invalid",
                    format!("This link is invalid: {reason}."),
                    path,
                );
                link.edge_id = Some(edge.id.clone());
                found.push(with_node(link, &edge.target));
            }
        }
        for node in doc.nodes() {
            if zones.unpaired.contains(&node.id) {
                found.push(with_node(
                    problem(
                        Severity::Error,
                        "zone-unpaired",
                        "This zone node has no partner.".to_owned(),
                        path,
                    ),
                    &node.id,
                ));
            }
        }
    }

    /// Links giving a value that varies per pixel to an input that needs a
    /// frame value, whose input then reads its stored value. A group instance's
    /// input is reported on the instance, in the document the user sees: a
    /// link inside the group from that input is never refused, its value is
    /// the stored one.
    fn frame_link_diagnostics(
        &self,
        frames: &FrameValueAnalysis,
        doc: &GraphDocument,
        path: &[String],
        found: &mut Vec<DiagnosticWire>,
    ) {
        let zones = self.zone_analysis(doc);
        for edge in doc.edges() {
            if zones.invalid_edges.contains(&edge.id) {
                continue;
            }
            let Some(FrameLink::Invalid { reason }) = frames.link(path, edge) else {
                continue;
            };
            let target = doc.node(&edge.target);
            let (code, message) = if enters_compute_zone(&zones, edge)
                || target.is_some_and(|n| n.is(CUSTOM_COMPUTE))
            {
                ("compute-link-invalid", reason)
            } else {
                let message = target
                    .filter(|n| n.is(NODE_GROUP))
                    .and_then(|n| self.group_input_label(n, &edge.target_handle))
                    .map_or(reason, |label| {
                        format!(
                            "{label} varies per pixel, and this group needs it to be the same for the whole frame."
                        )
                    });
                ("frame-link-invalid", message)
            };
            let mut link = problem(Severity::Error, code, message, path);
            link.edge_id = Some(edge.id.clone());
            link.socket = Some(edge.target_handle.clone());
            found.push(with_node(link, &edge.target));
        }
    }

    /// The label of a group instance's input, which a per-pixel value can't reach.
    fn group_input_label(&self, node: &GraphNode, handle: &str) -> Option<String> {
        resolve_descriptor(node, &self.project)
            .inputs
            .iter()
            .find(|input| input.id == handle)
            .map(|input| input.label.clone())
    }

    /// Unrolled repeat zones: only a repeat zone can be, and its count must be
    /// fixed when compiling and within the cap. Otherwise it compiles as a loop.
    fn unroll_diagnostics(
        &self,
        doc: &GraphDocument,
        path: &[String],
        found: &mut Vec<DiagnosticWire>,
    ) {
        for node in doc.nodes() {
            if node.data.unroll != Some(true) {
                continue;
            }
            if !node.is(REPEAT_INPUT) {
                found.push(with_node(
                    problem(
                        Severity::Error,
                        "zone-unroll-kind",
                        "Only a repeat zone can be unrolled: a passes or simulation zone steps once per pass or frame."
                            .to_owned(),
                        path,
                    ),
                    &node.id,
                ));
                continue;
            }
            let count = node
                .data
                .values
                .get(ITERATIONS_HANDLE)
                .map_or(i64::from(DEFAULT_ITERATIONS), InputValue::as_i64);
            if count > i64::from(MAX_UNROLL_ITERATIONS) {
                let mut issue = with_node(
                    problem(
                        Severity::Warning,
                        "zone-unroll-cap",
                        format!(
                            "This unrolled zone runs {count} iterations, more than the {MAX_UNROLL_ITERATIONS} an unrolled zone may run, so it compiles as a loop. Lower Iterations, or turn Unroll off."
                        ),
                        path,
                    ),
                    &node.id,
                );
                issue.socket = Some(ITERATIONS_HANDLE.to_owned());
                found.push(issue);
            }
        }
    }

    /// Links into the `index` of a Touch or Gamepad: it picks which live names the plan reads,
    /// so it's compiled in as the node stores it and the link is ignored.
    fn device_index_diagnostics(
        &self,
        doc: &GraphDocument,
        path: &[String],
        found: &mut Vec<DiagnosticWire>,
    ) {
        for edge in doc.edges() {
            if edge.target_handle != DEVICE_INDEX {
                continue;
            }
            let Some(node) = doc
                .node(&edge.target)
                .filter(|n| n.is(TOUCH) || n.is(GAMEPAD))
            else {
                continue;
            };
            let label = resolve_descriptor(node, &self.project).label.clone();
            let mut link = problem(
                Severity::Warning,
                "device-index-link",
                format!(
                    "The Index of this {label} comes from a value that isn't known when compiling, so the link is ignored and the Index the node stores is read. Set the Index on the node."
                ),
                path,
            );
            link.edge_id = Some(edge.id.clone());
            link.socket = Some(edge.target_handle.clone());
            found.push(with_node(link, &node.id));
        }
    }

    /// What body tracking's nodes get wrong: a Body Tracking whose picture isn't a Webcam's, a
    /// Video's or an Image's; a node that reads points from nothing, from a model that is off or
    /// for a person the tracker doesn't look for; and links into the inputs that are compiled in.
    fn tracking_diagnostics(
        &self,
        doc: &GraphDocument,
        path: &[String],
        found: &mut Vec<DiagnosticWire>,
    ) {
        use crate::nodes::tracking::{
            BODY_POINT, BODY_POINTS, BODY_TRACKING, FACE_EXPRESSION, PEOPLE, PERSON, POINT_NUMBER,
            TRACKING, is_tracking_node, point_choice, points_set,
        };
        use crate::passes::{TextureSources, TrackerRef};
        use frame_ir::tracking::{Model, PointChoice, Set};
        let nodes: Vec<&GraphNode> = doc
            .nodes()
            .iter()
            .filter(|n| is_tracking_node(&n.node_type))
            .collect();
        if nodes.is_empty() {
            return;
        }
        let sources = TextureSources::new(CodegenGraph {
            project: &self.project,
            resolver: &self.resolver,
        });
        for node in nodes {
            let label = resolve_descriptor(node, &self.project).label.clone();
            if node.is(BODY_TRACKING) {
                let at = TrackerRef {
                    path: path.to_vec(),
                    node: node.id.clone(),
                };
                if let Err(reason) = sources.tracker(&at) {
                    let mut issue = problem(Severity::Error, "tracking-source", reason, path);
                    issue.socket = Some("texture".to_owned());
                    found.push(with_node(issue, &node.id));
                }
                continue;
            }
            let Some(at) = sources.tracker_input(path, &node.id, TRACKING) else {
                let mut issue = problem(
                    Severity::Warning,
                    "tracking-unlinked",
                    format!(
                        "This {label} reads no Body Tracking, so its values stay at rest. Link a Body Tracking's tracking output to it."
                    ),
                    path,
                );
                issue.socket = Some(TRACKING.to_owned());
                found.push(with_node(issue, &node.id));
                continue;
            };
            let Ok(tracker) = sources.tracker(&at) else {
                continue;
            };
            let set = match node.node_type.as_str() {
                BODY_POINT => match point_choice(&node.data) {
                    Some(PointChoice::At(set, _)) => Some(set),
                    Some(PointChoice::FaceByNumber) => Some(Set::Face),
                    None => None,
                },
                BODY_POINTS => Some(points_set(&node.data)),
                FACE_EXPRESSION => Some(Set::Expression),
                _ => None,
            };
            let off = set.map(Set::model).filter(|model| match model {
                Model::Hands => !tracker.hands,
                Model::Body => !tracker.body,
                Model::Face => !tracker.face,
            });
            if let Some(model) = off {
                let model = model.label();
                found.push(with_node(
                    problem(
                        Severity::Warning,
                        "tracking-model-off",
                        format!(
                            "The {model} model is off on the Body Tracking this {label} reads, so its values stay at rest. Turn {model} on there."
                        ),
                        path,
                    ),
                    &node.id,
                ));
            }
            let person = u32::try_from(
                node.data
                    .values
                    .get(PERSON)
                    .map_or(0.0, |v| {
                        crate::nodes::cpu::stored_value(Some(v), WgslType::I32)[0]
                    })
                    .max(0.0) as i64,
            )
            .unwrap_or(0);
            if person >= tracker.people && node.node_type != BODY_TRACKING {
                let mut issue = problem(
                    Severity::Warning,
                    "tracking-person",
                    format!(
                        "This {label} follows person {person}, but its Body Tracking looks for {} {}, so its values stay at rest. Raise People there.",
                        tracker.people,
                        if tracker.people == 1 {
                            "person"
                        } else {
                            "people"
                        }
                    ),
                    path,
                );
                issue.socket = Some(PERSON.to_owned());
                found.push(with_node(issue, &node.id));
            }
        }
        for edge in doc.edges() {
            let Some(node) = doc
                .node(&edge.target)
                .filter(|n| is_tracking_node(&n.node_type))
            else {
                continue;
            };
            let handle = edge.target_handle.as_str();
            if ![PEOPLE, PERSON, POINT_NUMBER].contains(&handle) {
                continue;
            }
            let label = resolve_descriptor(node, &self.project).label.clone();
            let mut link = problem(
                Severity::Warning,
                "tracking-input-link",
                format!(
                    "The {handle} of this {label} comes from a value that isn't known when compiling, so the link is ignored and the value the node stores is read: it is compiled in, as it picks what the plan reads."
                ),
                path,
            );
            link.edge_id = Some(edge.id.clone());
            link.socket = Some(edge.target_handle.clone());
            found.push(with_node(link, &node.id));
        }
    }

    /// A node as its message names it: its registry type, or a called group's id.
    fn node_name(&self, node: &GraphNode) -> String {
        let stem = match node.definition_ref() {
            Some(reference) => reference.split('@').next().unwrap_or(reference),
            None => node.node_type.as_str(),
        };
        stem.trim_start_matches("std-").replace('-', "_")
    }

    /// A socket as its message names it: a called group's key for it, else its id.
    fn socket_key(&self, node: &GraphNode, handle: &str) -> String {
        node.definition_ref()
            .and_then(|r| self.project.document(r))
            .and_then(|def| {
                def.inputs
                    .iter()
                    .chain(def.outputs.iter())
                    .find(|h| h.id == handle)
            })
            .and_then(|h| h.key.clone())
            .unwrap_or_else(|| handle.to_owned())
    }

    /// Links whose sockets the nodes lack, and links whose types don't fit.
    fn edge_diagnostics(
        &self,
        doc: &GraphDocument,
        path: &[String],
        found: &mut Vec<DiagnosticWire>,
    ) {
        for edge in doc.edges() {
            let (Some(source), Some(target)) = (doc.node(&edge.source), doc.node(&edge.target))
            else {
                continue;
            };
            let (Some(source_types), Some(target_types)) = (
                self.types_of(&source.id, Some(path)),
                self.types_of(&target.id, Some(path)),
            ) else {
                continue;
            };
            let missing = if !source_types
                .resolved_outputs
                .iter()
                .any(|o| o.id == edge.source_handle)
            {
                Some((source, edge.source_handle.as_str()))
            } else if !target_types
                .resolved_inputs
                .iter()
                .any(|i| i.id == edge.target_handle)
            {
                Some((target, edge.target_handle.as_str()))
            } else {
                None
            };
            if let Some((node, socket)) = missing {
                let key = self.socket_key(node, socket);
                let mut link = problem(
                    Severity::Warning,
                    "link-socket-missing",
                    format!(
                        "The link uses \"{key}\", which the node doesn't have; it isn't drawn."
                    ),
                    path,
                );
                link.edge_id = Some(edge.id.clone());
                link.socket = Some(socket.to_owned());
                found.push(with_node(link, &node.id));
                continue;
            }
            if !self.link_fits_at(
                source,
                &edge.source_handle,
                target,
                &edge.target_handle,
                path,
            ) {
                let carried =
                    self.resolve_output_handle_type_at(&source.id, &edge.source_handle, path);
                let takes = self.resolve_input_type_at(&target.id, &edge.target_handle, path);
                let message = if carried.is_array() && !takes.is_array() {
                    format!(
                        "{}'s input \"{}\" takes {}, not {}: an array links only to an array input, so reduce it to a value first with a node that takes arrays",
                        self.node_name(target),
                        self.socket_key(target, &edge.target_handle),
                        takes.id(),
                        carried.id()
                    )
                } else {
                    format!(
                        "{}'s input \"{}\" takes {}, not {}",
                        self.node_name(target),
                        self.socket_key(target, &edge.target_handle),
                        takes.id(),
                        carried.id()
                    )
                };
                let mut link = problem(Severity::Error, "link-type-mismatch", message, path);
                link.edge_id = Some(edge.id.clone());
                link.socket = Some(edge.target_handle.clone());
                found.push(with_node(link, &target.id));
            }
        }
    }

    /// A group node's type variable that is free (no forced type) and that no
    /// link decides: it takes its first type, silently.
    fn unresolved_variables(
        &self,
        doc: &GraphDocument,
        node: &GraphNode,
        path: &[String],
        found: &mut Vec<DiagnosticWire>,
    ) {
        let linked: FxHashSet<&str> = doc
            .edges_into(&node.id)
            .map(|e| e.target_handle.as_str())
            .collect();
        let inputs = self.resolve_node_inputs_at(&node.id, path);
        for choice in self.variable_choices_at(&node.id, path) {
            if choice.forced.is_some() || !choice.inferable {
                continue;
            }
            let decided = inputs.iter().any(|input| {
                input.family.as_deref() == Some(choice.variable.id.as_str())
                    && linked.contains(input.id.as_str())
            });
            if !decided {
                let label = node
                    .definition_ref()
                    .and_then(|r| self.project.document(r))
                    .and_then(|d| d.label.clone())
                    .unwrap_or_else(|| "group".to_owned());
                found.push(with_node(
                    problem(
                        Severity::Warning,
                        "type-variable-unresolved",
                        format!(
                            "No link decides the type of \"{}\" on \"{label}\", so it takes {}.",
                            choice.variable.name,
                            choice.ty.wgsl_name()
                        ),
                        path,
                    ),
                    &node.id,
                ));
            }
        }
    }

    /// What codegen, naga and the renderers reject, from the plan the root generates.
    fn plan_diagnostics(&self) -> Vec<DiagnosticWire> {
        let root: Vec<String> = Vec::new();
        let options = ShaderOptions {
            glsl: true,
            uniform_scopes: vec![ROOT_ID.to_owned()],
            interface_only: false,
            no_folding: false,
            no_hoisting: false,
        };
        let program = match self.generate_with(&options) {
            Ok(program) => program,
            Err(CodegenError::Cycle) => {
                return vec![problem(
                    Severity::Error,
                    "codegen-cycle",
                    CodegenError::Cycle.to_string(),
                    &root,
                )];
            }
            Err(error @ CodegenError::Unsupported(_)) => {
                return vec![problem(
                    Severity::Error,
                    "codegen-unsupported",
                    error.to_string(),
                    &root,
                )];
            }
        };
        let mut found = Vec::new();
        for pass in program.plan.flat_passes() {
            for refusal in pass.unroll_refused.iter().filter(|r| r.count.is_none()) {
                let mut issue = with_node(
                    problem(
                        Severity::Warning,
                        "zone-unroll-count",
                        "The Iterations of this unrolled zone come from a value that isn't known when compiling, so the zone compiles as a loop. Leave Iterations unlinked, or feed it from a value known for every case the group is compiled for."
                            .to_owned(),
                        &refusal.node.path,
                    ),
                    &refusal.node.node,
                );
                issue.socket = Some(ITERATIONS_HANDLE.to_owned());
                found.push(issue);
            }
            for refusal in &pass.custom_refused {
                found.push(with_node(
                    problem(
                        Severity::Error,
                        "custom-wgsl-refused",
                        refusal.reason.clone(),
                        &refusal.node.path,
                    ),
                    &refusal.node.node,
                ));
            }
            let (path, node) = pass.source_node.as_ref().map_or((Vec::new(), None), |n| {
                (n.path.clone(), Some(n.node.as_str()))
            });
            if let Some(Err(error)) = pass.program.render().and_then(|p| p.glsl.as_ref()) {
                let (code, message) = match wgsl_error(pass.program.code()) {
                    Some(reason) => ("wgsl-invalid", reason),
                    None => ("webgl2-glsl-failed", error.clone()),
                };
                let mut item = problem(Severity::Error, code, message, &path);
                if code == "webgl2-glsl-failed" {
                    item.renderer = Some(Target::WebGl2);
                }
                found.push(match node {
                    Some(node) => with_node(item, node),
                    None => item,
                });
            }
        }
        for incompatibility in of_plan(&program.plan) {
            let target = incompatibility.target;
            let (code, message) = requirement_text(&incompatibility.requirement, target);
            let nodes: Vec<NodePath> = if incompatibility.nodes.is_empty() {
                vec![NodePath {
                    path: Vec::new(),
                    node: String::new(),
                }]
            } else {
                incompatibility.nodes
            };
            for node in nodes {
                let mut item = problem(Severity::Warning, code, message.clone(), &node.path);
                item.renderer = Some(target);
                if !node.node.is_empty() {
                    item = with_node(item, &node.node);
                }
                found.push(item);
            }
        }
        found
    }
}
