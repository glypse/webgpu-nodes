//! The add menu's catalog: every entry a graph can add, grouped by heading,
//! and the search over them.

use crate::enums::{EnumDocument, MATCH, MATCH_SELECTOR};
use crate::nodes::compute::{INVOCATION, WORKGROUP_READ, WORKGROUP_SHARE};
use crate::ufuzzy::{INF, UFuzzy};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::graph::{
    GROUP_INPUT, GROUP_OUTPUT, GraphModel, GraphNode, NODE_GROUP, Point, REROUTE, ROOT_ID,
};
use crate::library;
use crate::nodes::{default_data_for_type, registered, registered_nodes};
use crate::types::{
    EnumVariant, InputValue, NodeCategory, NodeData, NodeDescriptor, ResolvedNodeTypes, WgslType,
    enum_value, is_connection_compatible,
};
use crate::zones::{
    NEW_ITEM_HANDLE, ZoneKind, ZoneOptions, is_root, is_zone_input, paired_output_id,
    zone_options_with_library,
};

#[derive(Clone, Debug, PartialEq)]
pub enum EntryKind {
    Node {
        node_type: String,
    },
    /// An instance of an existing group definition.
    Group {
        definition_ref: String,
    },
    Zone(ZoneKind),
    /// A link from a reroute of the document whose links are hidden, or a
    /// reroute it feeds.
    Link {
        source: String,
    },
}

/// One of an entry's choices: `label` names it after the entry's own.
#[derive(Clone, Debug, PartialEq)]
pub struct EntryOption {
    pub label: String,
    pub data: NodeData,
    /// It's the option the entry is created with anyway.
    pub is_default: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AddMenuEntry {
    pub key: String,
    pub label: String,
    pub aliases: Vec<String>,
    /// Shown beside the label where names alone are ambiguous.
    pub description: Option<String>,
    pub heading: String,
    /// Nested sections under the heading it is listed in, outermost first.
    pub section: Vec<String>,
    /// The section of search results it is listed in, independent of `section`.
    pub search_section: Option<String>,
    pub kind: EntryKind,
    pub data: Option<NodeData>,
    /// Choices made when creating it (a type, an enum): search picks the
    /// options a query names.
    pub choices: Vec<Vec<EntryOption>>,
    /// Adding it here would make a group contain itself.
    pub disabled: bool,
    /// An unused group definition, which the menu offers to delete.
    pub deletable: bool,
}

pub const GROUPS_HEADING: &str = "Groups";
pub const NAMED_REROUTES: &str = "Named reroutes";

fn category_from_id(id: &str) -> Option<NodeCategory> {
    NodeCategory::ALL.into_iter().find(|c| c.id() == id)
}

/// The heading a library category is listed under: a node category's
/// label, or the category itself when it names a heading of its own.
fn heading_of(category: &str) -> String {
    category_from_id(category).map_or_else(|| category.to_owned(), |c| category_label(c).to_owned())
}

pub fn category_label(category: NodeCategory) -> &'static str {
    match category {
        NodeCategory::Input => "Input",
        NodeCategory::Math => "Math",
        NodeCategory::Vector => "Vector",
        NodeCategory::Logic => "Logic",
        NodeCategory::Integer => "Integer",
        NodeCategory::Converter => "Converter",
        NodeCategory::Zone => "Zones",
        NodeCategory::Color => "Color",
        NodeCategory::Texture => "Texture",
        NodeCategory::Misc => "Miscellaneous",
        NodeCategory::Layout => "Layout",
    }
}

fn merge_data(base: &NodeData, over: &NodeData) -> NodeData {
    let mut data = over.with_defaults(base);
    data.label = over.label.clone().or_else(|| base.label.clone());
    data
}

fn zone_description(kind: ZoneKind) -> Option<&'static str> {
    Some(match kind {
        ZoneKind::Repeat => "Runs per pixel, inside one pass",
        ZoneKind::Simulation => "Keeps state between frames",
        ZoneKind::Passes => "Repeats whole passes, keeping textures between iterations",
        ZoneKind::Compute => "Runs once per invocation of a compute pass, writing textures",
    })
}

/// `entry` created with `options` picked, named after them.
pub fn with_options(entry: &AddMenuEntry, options: &[EntryOption]) -> AddMenuEntry {
    if options.is_empty() {
        return entry.clone();
    }
    let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
    // An option the entry has anyway names it and doesn't change what it makes.
    let mut key = vec![entry.key.as_str()];
    key.extend(
        options
            .iter()
            .filter(|o| !o.is_default)
            .map(|o| o.label.as_str()),
    );
    let mut label = vec![entry.label.as_str()];
    label.extend(&labels);
    let data = options
        .iter()
        .fold(entry.data.clone().unwrap_or_default(), |data, o| {
            merge_data(&data, &o.data)
        });
    AddMenuEntry {
        key: key.join("~"),
        label: label.join(" "),
        data: Some(data),
        choices: Vec::new(),
        ..entry.clone()
    }
}

/// The entry a menu key names: an entry's own key, or that key with options
/// picked after it, their labels `~`-separated (`node:declare~vec3f`). An
/// option is one of the entry's choices, or a type of its type family.
pub fn entry_named(model: &GraphModel, key: &str) -> Result<AddMenuEntry, String> {
    let entries = add_menu_entries(model);
    if let Some(entry) = entries.iter().find(|e| e.key == key) {
        return Ok(entry.clone());
    }
    // The longest entry key the name starts with. A key can hold `~` when an imported
    // group's reference does: those references aren't checked, so the split can't be at the first `~`.
    let (base, rest) = entries
        .iter()
        .filter_map(|e| {
            let rest = key.strip_prefix(e.key.as_str())?.strip_prefix('~')?;
            Some((e, rest))
        })
        .max_by_key(|(e, _)| e.key.len())
        .ok_or_else(|| format!("names no menu entry \"{key}\""))?;
    let options = rest
        .split('~')
        .map(|label| {
            option_named(base, label)
                .ok_or_else(|| format!("\"{label}\" is not an option of \"{}\"", base.label))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(with_options(base, &options))
}

/// The option of `entry` labelled `label`, from its choices or its type family.
fn option_named(entry: &AddMenuEntry, label: &str) -> Option<EntryOption> {
    if let Some(option) = entry.choices.iter().flatten().find(|o| o.label == label) {
        return Some(option.clone());
    }
    let EntryKind::Node { node_type } = &entry.kind else {
        return None;
    };
    let family = registered(node_type)?.type_family.clone()?;
    let ty = family.types.iter().find(|t| t.id() == label)?;
    let mut data = NodeData::default();
    data.types.insert(family.key.clone(), *ty);
    Some(EntryOption {
        label: label.to_owned(),
        data,
        is_default: false,
    })
}

/// Choices with more than one option, their labels qualified where two
/// choices share one.
fn choice_options(choices: Vec<(String, Vec<EntryOption>)>) -> Vec<Vec<EntryOption>> {
    let useful: Vec<_> = choices.into_iter().filter(|(_, o)| o.len() > 1).collect();
    let labels: Vec<&str> = useful
        .iter()
        .flat_map(|(_, o)| o.iter().map(|o| o.label.as_str()))
        .collect();
    let ambiguous: FxHashSet<String> = labels
        .iter()
        .enumerate()
        .filter(|(i, l)| labels.iter().position(|x| x == *l) != Some(*i))
        .map(|(_, l)| (*l).to_owned())
        .collect();
    useful
        .into_iter()
        .map(|(name, options)| {
            options
                .into_iter()
                .map(|o| {
                    if ambiguous.contains(&o.label) {
                        EntryOption {
                            label: format!("{name} {}", o.label),
                            ..o
                        }
                    } else {
                        o
                    }
                })
                .collect()
        })
        .collect()
}

fn node_choices(descriptor: &NodeDescriptor) -> Vec<Vec<EntryOption>> {
    let mut choices = Vec::new();
    if let Some(pickable) = descriptor.pickable_types() {
        let default = if pickable.inferable {
            None
        } else {
            descriptor
                .default_data
                .types
                .get(&pickable.key)
                .copied()
                .or_else(|| pickable.types.first().copied())
        };
        choices.push((
            "Type".to_owned(),
            pickable
                .types
                .iter()
                .map(|t| {
                    let mut data = NodeData::default();
                    data.types.insert(pickable.key.clone(), *t);
                    EntryOption {
                        label: t.id().to_owned(),
                        data,
                        is_default: Some(*t) == default,
                    }
                })
                .collect(),
        ));
    }
    for setting in &descriptor.settings {
        let default = setting.value(&descriptor.default_data).to_owned();
        choices.push((
            setting.label.to_owned(),
            setting
                .options
                .iter()
                .map(|(value, label)| EntryOption {
                    label: (*label).to_owned(),
                    data: NodeData::default().setting(setting.key, value),
                    is_default: *value == default,
                })
                .collect(),
        ));
    }
    choice_options(choices)
}

fn group_choices(definition: &crate::graph::GraphDocument) -> Vec<Vec<EntryOption>> {
    let mut choices = Vec::new();
    for variable in &definition.type_variables {
        choices.push((
            variable.name.clone(),
            variable
                .types
                .iter()
                .map(|t| {
                    let mut data = NodeData::default();
                    data.types.insert(variable.id.clone(), *t);
                    EntryOption {
                        label: t.id().to_owned(),
                        data,
                        is_default: false,
                    }
                })
                .collect(),
        ));
    }
    for input in &definition.inputs {
        let Some(variants) = input.variants.as_ref().filter(|_| input.owner.is_none()) else {
            continue;
        };
        let default = enum_value(definition.defaults.get(&input.id), variants);
        choices.push((
            input.label.clone(),
            variants
                .iter()
                .map(|v: &EnumVariant| {
                    let mut data = NodeData::default();
                    data.values
                        .insert(input.id.clone(), InputValue::from(v.value));
                    EntryOption {
                        label: v.label.clone(),
                        data,
                        is_default: Some(v.value) == default,
                    }
                })
                .collect(),
        ));
    }
    choice_options(choices)
}

/// Every entry of the add menu in menu order, without developer-tool nodes.
pub fn add_menu_entries(model: &GraphModel) -> Vec<AddMenuEntry> {
    add_menu_entries_with(model, false)
}

/// Every entry of the add menu in menu order: registered nodes by category,
/// then the groups of the project. Developer-tool nodes are listed only with
/// `developer_tools`.
pub fn add_menu_entries_with(model: &GraphModel, developer_tools: bool) -> Vec<AddMenuEntry> {
    let mut entries = Vec::new();
    let zone = |key: &str, label: &str, aliases: &[&str], kind| AddMenuEntry {
        description: zone_description(kind).map(str::to_owned),
        key: key.to_owned(),
        label: label.to_owned(),
        aliases: aliases.iter().map(|a| (*a).to_owned()).collect(),
        heading: category_label(NodeCategory::Zone).to_owned(),
        section: Vec::new(),
        search_section: None,
        kind: EntryKind::Zone(kind),
        data: None,
        choices: Vec::new(),
        disabled: false,
        deletable: false,
    };
    entries.push(zone(
        "zone:repeat",
        "Repeat Zone",
        &["Loop", "For Loop", "For Each", "Iterate", "While"],
        ZoneKind::Repeat,
    ));
    entries.push(zone(
        "zone:simulation",
        "Simulation Zone",
        &[
            "Feedback",
            "Previous Frame",
            "Persistent",
            "State",
            "Ping Pong",
        ],
        ZoneKind::Simulation,
    ));
    entries.push(zone(
        "zone:passes",
        "Repeat Passes",
        &["Loop", "Iterate", "Multipass", "For Loop"],
        ZoneKind::Passes,
    ));
    entries.push(zone(
        "zone:compute",
        "Compute Zone",
        &[
            "Compute",
            "Compute Shader",
            "Dispatch",
            "Kernel",
            "Workgroup",
        ],
        ZoneKind::Compute,
    ));
    for descriptor in registered_nodes() {
        if descriptor.hidden || (descriptor.dev && !developer_tools) {
            continue;
        }
        entries.push(AddMenuEntry {
            description: None,
            key: format!("node:{}", descriptor.type_id),
            label: descriptor.label.clone(),
            aliases: descriptor.aliases.clone(),
            heading: category_label(descriptor.category).to_owned(),
            section: Vec::new(),
            search_section: None,
            kind: EntryKind::Node {
                node_type: descriptor.type_id.clone(),
            },
            data: None,
            choices: node_choices(descriptor),
            disabled: false,
            deletable: false,
        });
    }
    // Adding a group is a menu entry, though the node type has no descriptor
    // in the registry: its sockets are its definition's.
    entries.push(AddMenuEntry {
        description: None,
        key: format!("node:{NODE_GROUP}"),
        label: "Group".to_owned(),
        aliases: Vec::new(),
        heading: category_label(NodeCategory::Misc).to_owned(),
        section: Vec::new(),
        search_section: None,
        kind: EntryKind::Node {
            node_type: NODE_GROUP.to_owned(),
        },
        data: None,
        choices: Vec::new(),
        disabled: false,
        deletable: false,
    });
    for node in model
        .active_document()
        .nodes()
        .iter()
        .filter(|n| n.is(REROUTE) && n.data.hide_links == Some(true))
    {
        entries.push(AddMenuEntry {
            description: None,
            key: format!("link:{}", node.id),
            label: model.node_label(&node.id),
            aliases: vec!["Get".to_owned(), "Named reroute".to_owned()],
            heading: category_label(NodeCategory::Layout).to_owned(),
            section: vec![NAMED_REROUTES.to_owned()],
            search_section: None,
            kind: EntryKind::Link {
                source: node.id.clone(),
            },
            data: None,
            choices: Vec::new(),
            disabled: false,
            deletable: false,
        });
    }
    let in_root = model.active_definition_ref() == ROOT_ID;
    // A document has one Group Input: its sockets are the definition's inputs.
    let has_group_input = model
        .active_document()
        .nodes()
        .iter()
        .any(|n| n.is(GROUP_INPUT));
    for (ty, label, category, aliases) in [
        (
            GROUP_INPUT,
            "Group Input",
            NodeCategory::Input,
            ["Parameters", "Arguments"],
        ),
        (
            GROUP_OUTPUT,
            "Group Output",
            NodeCategory::Misc,
            ["Result", "Return"],
        ),
    ] {
        if in_root && ty == GROUP_OUTPUT {
            continue;
        }
        entries.push(AddMenuEntry {
            description: None,
            key: format!("node:{ty}"),
            label: label.to_owned(),
            aliases: aliases.iter().map(|a| (*a).to_owned()).collect(),
            heading: category_label(category).to_owned(),
            section: Vec::new(),
            search_section: None,
            kind: EntryKind::Node {
                node_type: ty.to_owned(),
            },
            data: None,
            choices: Vec::new(),
            disabled: ty == GROUP_INPUT && has_group_input,
            deletable: false,
        });
    }
    for entry in library::entries() {
        let reference = &entry.reference;
        entries.push(AddMenuEntry {
            description: None,
            key: format!("group:{}", entry.id),
            label: entry.label.clone(),
            aliases: entry.aliases.clone(),
            heading: heading_of(&entry.category),
            section: entry.section.clone(),
            search_section: entry.search_section.clone(),
            kind: EntryKind::Group {
                definition_ref: reference.clone(),
            },
            data: None,
            choices: model
                .project()
                .document(reference)
                .map(group_choices)
                .unwrap_or_default(),
            disabled: model.would_create_group_cycle(reference),
            deletable: false,
        });
    }
    let used: FxHashSet<&str> = model
        .project()
        .definitions
        .values()
        .flat_map(|d| d.group_refs())
        .collect();
    for (reference, doc) in &model.project().definitions {
        if reference == ROOT_ID || library::is_library_ref(reference) {
            continue;
        }
        entries.push(AddMenuEntry {
            description: None,
            key: format!("group:{reference}"),
            label: doc.label.clone().unwrap_or_else(|| "Group".to_owned()),
            aliases: Vec::new(),
            heading: GROUPS_HEADING.to_owned(),
            section: Vec::new(),
            search_section: None,
            kind: EntryKind::Group {
                definition_ref: reference.clone(),
            },
            data: None,
            choices: group_choices(doc),
            disabled: model.would_create_group_cycle(reference),
            deletable: !used.contains(reference.as_str()),
        });
    }
    let rank = |heading: &str| {
        NodeCategory::ALL
            .iter()
            .position(|c| category_label(*c) == heading)
            .unwrap_or(if heading == GROUPS_HEADING {
                NodeCategory::ALL.len()
            } else {
                usize::MAX
            })
    };
    entries.sort_by_key(|e| rank(&e.heading));
    entries
}

/// Entries under their heading, keeping order.
pub fn group_by_heading(entries: &[AddMenuEntry]) -> Vec<(String, Vec<&AddMenuEntry>)> {
    let mut groups: Vec<(String, Vec<&AddMenuEntry>)> = Vec::new();
    for entry in entries {
        match groups.iter_mut().find(|(h, _)| *h == entry.heading) {
            Some((_, list)) => list.push(entry),
            None => groups.push((entry.heading.clone(), vec![entry])),
        }
    }
    groups
}

/// Creates what an entry stands for at `position`; returns the id of the
/// created node (a zone's input).
pub fn add_entry(model: &mut GraphModel, entry: &AddMenuEntry, position: Point) -> Option<String> {
    if entry.disabled {
        return None;
    }
    match &entry.kind {
        EntryKind::Zone(kind) => model.create_zone(*kind, position),
        EntryKind::Group { definition_ref } => {
            let id = model.add_group_instance(definition_ref, position)?;
            if let Some(data) = &entry.data {
                let data = data.clone();
                model.update_node_data(&id, |d| {
                    d.types.extend(data.types);
                    d.values.extend(data.values);
                });
            }
            Some(id)
        }
        EntryKind::Node { node_type } if node_type == NODE_GROUP => model.create_group(position),
        // Boundaries take their sockets from the definition, so no registered descriptor is needed.
        EntryKind::Node { node_type } if node_type == GROUP_INPUT || node_type == GROUP_OUTPUT => {
            model.add_boundary_node(node_type, position)
        }
        EntryKind::Node { node_type } => {
            model.add_node_with(node_type, position, entry.data.clone())
        }
        EntryKind::Link { source } => {
            model.active_document().node(source)?;
            let reroute = model.add_node(REROUTE, position)?;
            model.connect(crate::graph::Connection::new(source, "out", &reroute, "in"));
            Some(reroute)
        }
    }
}

/// The link a dragged connection started from.
#[derive(Clone, Debug)]
pub struct Pending {
    pub node: String,
    pub handle: String,
    /// Dragged from an output.
    pub from_output: bool,
}

/// A fresh node's types as the model resolves them: its data's picked types
/// applied, as adding it would give.
fn fresh_types(model: &GraphModel, node: &GraphNode) -> ResolvedNodeTypes {
    model.resolver().resolve_probe(model.project(), node)
}

/// Works out the types of the library groups from the `from`th on, `count` of them, as a menu
/// probing them would: what a library group's nodes decide of its outputs is kept for every
/// project. Returns the index to go on from, which is the library's size when it's all done.
pub fn warm_library_types(model: &GraphModel, from: usize, count: usize) -> usize {
    let entries = crate::library::entries();
    let end = from.saturating_add(count).min(entries.len());
    for entry in entries.iter().take(end).skip(from) {
        let mut node = GraphNode::new("probe", NODE_GROUP, Point::default());
        node.group = Some(crate::graph::GroupRef {
            definition_ref: entry.reference.clone(),
            locked: true,
        });
        let _ = model.resolver().resolve_probe(model.project(), &node);
    }
    end.max(from.min(entries.len()))
}

fn fresh_node(entry: &AddMenuEntry) -> Option<GraphNode> {
    match &entry.kind {
        EntryKind::Group { definition_ref } => {
            // A probe for the node's handles: its id is never stored.
            let mut node = GraphNode::new("probe", NODE_GROUP, Point::default());
            node.data = entry.data.clone().unwrap_or_default();
            node.group = Some(crate::graph::GroupRef {
                definition_ref: definition_ref.clone(),
                locked: true,
            });
            Some(node)
        }
        EntryKind::Node { node_type } if node_type != NODE_GROUP => {
            registered(node_type)?;
            let mut node = GraphNode::new("probe", node_type, Point::default());
            node.data = match &entry.data {
                Some(d) => d.with_defaults(&default_data_for_type(node_type)),
                None => default_data_for_type(node_type),
            };
            Some(node)
        }
        _ => None,
    }
}

/// The handle of a freshly created `entry` a link dragged from `pending`
/// would connect to; handles of the dragged value's scalar kind first.
pub fn entry_handle_for(
    model: &GraphModel,
    entry: &AddMenuEntry,
    pending: &Pending,
) -> Option<String> {
    if let EntryKind::Zone(kind) = entry.kind {
        // Only a compute zone gives a buffer, and no zone's new item takes one.
        let buffer = !pending.from_output
            && model
                .resolve_input_type(&pending.node, &pending.handle)
                .is_buffer();
        let refused = if pending.from_output {
            model
                .resolve_output_handle_type(&pending.node, &pending.handle)
                .is_buffer()
        } else {
            buffer && kind != ZoneKind::Compute
        };
        return (!refused).then(|| NEW_ITEM_HANDLE.to_owned());
    }
    if let EntryKind::Link { source } = &entry.kind {
        let link = crate::graph::Connection::new(source, "out", &pending.node, &pending.handle);
        return (!pending.from_output && model.is_valid_connection(&link))
            .then(|| "out".to_owned());
    }
    let node = fresh_node(entry)?;
    let types = fresh_types(model, &node);
    let rank = |candidates: &[WgslType], value: WgslType, value_is_source: bool| -> u8 {
        let fits: Vec<_> = candidates
            .iter()
            .filter(|t| {
                if value_is_source {
                    is_connection_compatible(value, **t)
                } else {
                    is_connection_compatible(**t, value)
                }
            })
            .collect();
        if fits.is_empty() {
            2
        } else if fits.iter().any(|t| t.kind() == value.kind()) {
            0
        } else {
            1
        }
    };
    let mut found: Option<String> = None;
    let mut best = 2;
    if pending.from_output {
        let value = model.resolve_output_handle_type(&pending.node, &pending.handle);
        for input in &types.resolved_inputs {
            let score = rank(&input.types, value, true);
            if score < best {
                best = score;
                found = Some(input.id.clone());
            }
        }
    } else {
        let value = model.resolve_input_type(&pending.node, &pending.handle);
        for output in &types.resolved_outputs {
            let score = rank(&[output.ty], value, false);
            if score < best {
                best = score;
                found = Some(output.id.clone());
            }
        }
    }
    found
}

/// The zones a link dragged from `pending` joins a new node into, read once per offer.
struct Joining {
    /// The kinds of the zones around the dragged node, innermost first.
    kinds: Vec<ZoneKind>,
    /// Whether the dragged node's document is the project's root.
    root: bool,
    /// The groups holding what each zone rule is about.
    options: std::rc::Rc<ZoneOptions>,
}

impl Joining {
    fn of(model: &GraphModel, pending: &Pending) -> Self {
        let doc = model.active_document();
        let zones = model.zone_analysis(doc);
        // A boundary's links reach into its zone, or out of it when it's the output.
        let start = match zones.zone_of_boundary.get(&pending.node) {
            Some(zone) if is_zone_input(node_type_of(doc, &pending.node)) => Some(zone.clone()),
            Some(zone) => zones.zones.get(zone).and_then(|z| z.parent.clone()),
            None => zones.node_zone.get(&pending.node).cloned(),
        };
        let mut kinds = Vec::new();
        let mut current = start;
        while let Some(zone) = current.and_then(|id| zones.zones.get(&id)) {
            kinds.push(zone.kind);
            current = zone.parent.clone();
        }
        Self {
            kinds,
            root: is_root(&model.project, doc),
            options: zone_options_with_library(&model.project),
        }
    }

    fn in_compute(&self) -> bool {
        self.kinds.contains(&ZoneKind::Compute)
    }

    /// Inside a repeat or compute zone, where a pass or a compute zone can't go.
    fn in_pass_or_compute(&self) -> bool {
        self.kinds
            .iter()
            .any(|k| matches!(k, ZoneKind::Repeat | ZoneKind::Compute))
    }
}

fn node_type_of<'a>(doc: &'a crate::graph::GraphDocument, node: &str) -> &'a str {
    doc.node(node).map_or("", |n| n.node_type.as_str())
}

/// Whether the zone rules let a new node of `entry` join the link dragged from `pending`, as
/// `analyze_zones` checks it. The new node sits in the dragged node's zones. A compute-only
/// node needs a compute zone around it at the root, and a node taking the dragged value is
/// refused by the zones it would be nested in (`joining`'s kinds), by what it holds.
fn zones_allow(
    model: &GraphModel,
    joining: &Joining,
    entry: &AddMenuEntry,
    pending: &Pending,
    handle: &str,
) -> bool {
    let downstream = pending.from_output;
    let options = &joining.options;
    match &entry.kind {
        EntryKind::Zone(kind) => match kind {
            ZoneKind::Simulation => !(downstream && !joining.kinds.is_empty()),
            ZoneKind::Passes | ZoneKind::Compute => !(downstream && joining.in_pass_or_compute()),
            ZoneKind::Repeat => true,
        },
        EntryKind::Node { node_type } => {
            let compute_only =
                [INVOCATION, WORKGROUP_SHARE, WORKGROUP_READ].contains(&node_type.as_str());
            if compute_only && joining.root && !joining.in_compute() {
                return false;
            }
            if node_type == MATCH && handle == MATCH_SELECTOR {
                // A Match's cases come from an enum: only an enum output can pick one.
                return !downstream
                    || EnumDocument::of(model.active_document())
                        .enum_of_output(&pending.node, &pending.handle)
                        .is_some();
            }
            true
        }
        EntryKind::Group { definition_ref } => {
            let d = definition_ref.as_str();
            if joining.root
                && !joining.in_compute()
                && (options.invoking.contains(d)
                    || options.sharing.contains(d)
                    || options.reading.contains(d))
            {
                return false;
            }
            !(downstream
                && ((options.simulating.contains(d) && !joining.kinds.is_empty())
                    || ((options.looping.contains(d) || options.computing.contains(d))
                        && joining.in_pass_or_compute())))
        }
        EntryKind::Link { .. } => true,
    }
}

/// Whether a link dragged from `pending` takes `entry` as a new node, the answer `connectable_entries`
/// and the search give. It is decided by the graph's rules, not by adding the node.
pub fn accepts_link<'a>(
    model: &'a GraphModel,
    pending: &'a Pending,
) -> impl Fn(&AddMenuEntry) -> bool + 'a {
    let joining = (!model.is_locked()).then(|| Joining::of(model, pending));
    move |entry| {
        let Some(joining) = &joining else {
            return false;
        };
        entry_handle_for(model, entry, pending)
            .is_some_and(|handle| zones_allow(model, joining, entry, pending, &handle))
    }
}

/// The entries a link dragged from `pending` can be dropped into. A node
/// whose type is picked comes as one entry per type that fits the link
/// exactly, e.g. "Declare vec3f" to feed a vec3f input.
pub fn connectable_entries(
    model: &GraphModel,
    entries: &[AddMenuEntry],
    pending: &Pending,
) -> Vec<AddMenuEntry> {
    let accepts = accepts_link(model, pending);
    let mut out = Vec::new();
    for entry in entries {
        let typed: Vec<AddMenuEntry> = typed_entries(model, entry, pending)
            .into_iter()
            .filter(|variant| accepts(variant))
            .collect();
        if !typed.is_empty() {
            out.extend(typed);
        } else if accepts(entry) {
            out.push(entry.clone());
        }
    }
    out
}

pub(crate) fn typed_entries(
    model: &GraphModel,
    entry: &AddMenuEntry,
    pending: &Pending,
) -> Vec<AddMenuEntry> {
    let EntryKind::Node { node_type } = &entry.kind else {
        return Vec::new();
    };
    let Some(family) = registered(node_type).and_then(|d| d.type_family.clone()) else {
        return Vec::new();
    };
    let others: Vec<Vec<EntryOption>> = entry
        .choices
        .iter()
        .filter(|choice| {
            choice
                .iter()
                .all(|o| !o.data.types.contains_key(&family.key))
        })
        .cloned()
        .collect();
    let value = if pending.from_output {
        model.resolve_output_handle_type(&pending.node, &pending.handle)
    } else {
        model.resolve_input_type(&pending.node, &pending.handle)
    };
    family
        .types
        .iter()
        .filter(|t| !(pending.from_output && **t == value))
        .filter_map(|t| {
            let mut data = NodeData::default();
            data.types.insert(family.key.clone(), *t);
            let option = EntryOption {
                label: t.id().to_owned(),
                data,
                is_default: false,
            };
            let variant = AddMenuEntry {
                description: None,
                choices: others.clone(),
                ..with_options(entry, &[option])
            };
            let node = fresh_node(&variant)?;
            let types = fresh_types(model, &node);
            let exact = if pending.from_output {
                types
                    .resolved_inputs
                    .iter()
                    .any(|i| i.types.contains(&value))
            } else {
                types.resolved_outputs.iter().any(|o| o.ty == value)
            };
            exact.then_some(variant)
        })
        .collect()
}

/// Creates the entry and links it to the dragged connection's handle.
pub fn add_entry_connected(
    model: &mut GraphModel,
    entry: &AddMenuEntry,
    position: Point,
    pending: &Pending,
) -> Option<String> {
    let handle = entry_handle_for(model, entry, pending);
    // A named reroute is linked to straight away, wherever it is.
    if let EntryKind::Link { source } = &entry.kind {
        let handle = handle?;
        model.connect(crate::graph::Connection::new(
            source,
            handle,
            &pending.node,
            &pending.handle,
        ));
        return Some(source.clone());
    }
    // Feeding an input: the new node's outputs sit at the drop point.
    let upstream = !pending.from_output;
    let offset = if !upstream {
        0.0
    } else if matches!(entry.kind, EntryKind::Zone(_)) {
        450.0 + 180.0
    } else {
        180.0
    };
    let created = add_entry(model, entry, Point::new(position.x - offset, position.y))?;
    let Some(handle) = handle else {
        return Some(created);
    };
    let node = if matches!(entry.kind, EntryKind::Zone(_)) && upstream {
        model
            .active_document()
            .node(&created)
            .and_then(paired_output_id)
            .map_or(created.clone(), str::to_owned)
    } else {
        created.clone()
    };
    let connection = if upstream {
        crate::graph::Connection::new(node, handle, &pending.node, &pending.handle)
    } else {
        crate::graph::Connection::new(&pending.node, &pending.handle, node, handle)
    };
    if model.is_valid_connection(&connection) {
        model.connect(connection);
    }
    Some(created)
}

// --- Search ---

/// An entry search found, with where the query matched.
#[derive(Clone, Debug)]
pub struct SearchResult {
    pub entry: AddMenuEntry,
    /// The alias matched, when the label didn't.
    pub alias: Option<String>,
    /// Byte ranges of the label that matched.
    pub label_ranges: Vec<(usize, usize)>,
    pub alias_ranges: Vec<(usize, usize)>,
}

/// Search results in their search sections: the main results first, then
/// each section's in the order they first appear, keeping the results' order
/// within each.
pub fn group_by_search_section(
    results: &[SearchResult],
) -> Vec<(Option<String>, Vec<&SearchResult>)> {
    let mut sections: Vec<Option<String>> = vec![None];
    for section in results
        .iter()
        .filter_map(|r| r.entry.search_section.as_ref())
    {
        if !sections.contains(&Some(section.clone())) {
            sections.push(Some(section.clone()));
        }
    }
    sections
        .into_iter()
        .filter_map(|section| {
            let inside: Vec<&SearchResult> = results
                .iter()
                .filter(|r| r.entry.search_section == section)
                .collect();
            (!inside.is_empty()).then_some((section, inside))
        })
        .collect()
}

/// The two matchers: letters may be skipped, and one edit per word.
const INSERTIONS: UFuzzy = UFuzzy::new(0, INF, 0, 0, 0);
const TYPOS: UFuzzy = UFuzzy::new(1, 1, 1, 1, 1);
/// Query words tried in every order.
const OUT_OF_ORDER: usize = 3;
/// Most combinations of options searched per entry.
const MAX_COMBINATIONS: usize = 64;

/// Where a picked option's label sits in a candidate's name and in the entry's label.
struct OptionSpan {
    in_name: usize,
    in_label: usize,
    length: usize,
}

/// A name an entry is searched by, with the options picked for it.
struct Candidate {
    entry: AddMenuEntry,
    key: String,
    name: String,
    alias: Option<String>,
    options: Vec<OptionSpan>,
}

/// Labels of the options a query names: those a word of it matches.
fn named_options(entries: &[AddMenuEntry], query: &str) -> FxHashSet<String> {
    let mut labels: Vec<String> = Vec::new();
    for option in entries.iter().flat_map(|e| e.choices.iter().flatten()) {
        if !labels.contains(&option.label) {
            labels.push(option.label.clone());
        }
    }
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let mut named = FxHashSet::default();
    for term in INSERTIONS.split(query) {
        for fuzzy in [INSERTIONS, TYPOS] {
            for i in fuzzy.filter(&refs, &term, None).unwrap_or_default() {
                if let Some(label) = labels.get(i) {
                    named.insert(label.clone());
                }
            }
        }
    }
    named
}

/// Every way of picking, in each choice, none or one of the `named` options.
fn combinations(choices: &[Vec<EntryOption>], named: &FxHashSet<String>) -> Vec<Vec<EntryOption>> {
    let mut combos: Vec<Vec<EntryOption>> = vec![Vec::new()];
    for choice in choices {
        let options: Vec<&EntryOption> =
            choice.iter().filter(|o| named.contains(&o.label)).collect();
        if options.is_empty() {
            continue;
        }
        combos = combos
            .iter()
            .flat_map(|combo| {
                let mut out = vec![combo.clone()];
                for o in &options {
                    let mut c = combo.clone();
                    c.push((*o).clone());
                    out.push(c);
                }
                out
            })
            .take(MAX_COMBINATIONS)
            .collect();
    }
    combos
}

fn candidates_of(entry: &AddMenuEntry, named: &FxHashSet<String>) -> Vec<Candidate> {
    let mut names: Vec<(String, Option<String>)> = vec![(entry.label.clone(), None)];
    names.extend(entry.aliases.iter().map(|a| (a.clone(), Some(a.clone()))));
    let mut out = Vec::new();
    for picked in combinations(&entry.choices, named) {
        let created = with_options(entry, &picked);
        let key = std::iter::once(entry.key.clone())
            .chain(
                picked
                    .iter()
                    .filter(|o| !o.is_default)
                    .map(|o| o.label.clone()),
            )
            .collect::<Vec<_>>()
            .join("~");
        for (name, alias) in &names {
            let mut options = Vec::new();
            let mut in_name = name.len() + 1;
            let mut in_label = entry.label.len() + 1;
            for o in &picked {
                options.push(OptionSpan {
                    in_name,
                    in_label,
                    length: o.label.len(),
                });
                in_name += o.label.len() + 1;
                in_label += o.label.len() + 1;
            }
            let mut parts = vec![name.clone()];
            parts.extend(picked.iter().map(|o| o.label.clone()));
            out.push(Candidate {
                entry: created.clone(),
                key: key.clone(),
                name: parts.join(" "),
                alias: alias.clone(),
                options,
            });
        }
    }
    out
}

/// Candidates matching `query` with `fuzzy`, best first, with the ranges
/// matched in each name and a tier: letter-for-letter label, then alias, then
/// skipped letters, then matches that need the heading.
fn rank(fuzzy: &UFuzzy, candidates: &[Candidate], query: &str) -> Vec<(usize, Vec<usize>, u8)> {
    let haystack: Vec<String> = candidates
        .iter()
        .map(|c| format!("{} {}", c.name, c.entry.heading))
        .collect();
    let refs: Vec<&str> = haystack.iter().map(String::as_str).collect();
    let Some(ranked) = fuzzy.search(&refs, query, OUT_OF_ORDER, usize::MAX) else {
        return Vec::new();
    };
    let info = &ranked.info;
    ranked
        .order
        .iter()
        .filter_map(|&i| {
            let ci = *info.idx.get(i)?;
            let candidate = candidates.get(ci)?;
            let all = info.ranges.get(i)?;
            let name_len = candidate.name.len();
            let ranges: Vec<usize> = all
                .chunks(2)
                .filter(|pair| pair[0] < name_len)
                .flatten()
                .copied()
                .collect();
            let in_heading = ranges.len() < all.len();
            let skipped = info.intra_ins.get(i).copied().unwrap_or(0) > 0;
            let tier = u8::from(in_heading) * 4
                + u8::from(skipped) * 2
                + u8::from(candidate.alias.is_some());
            Some((ci, ranges, tier))
        })
        .collect()
}

/// Entries matching `query`, best first. Options of an entry's choices the
/// query names are picked (as many as it names, when each matches letters),
/// and those an entry is created with anyway only rename it. `accepts` rules
/// out entries with options picked that can't be used.
pub fn search_entries(
    entries: &[AddMenuEntry],
    query: &str,
    accepts: &dyn Fn(&AddMenuEntry) -> bool,
) -> Vec<SearchResult> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    let named = named_options(entries, query);
    let candidates: Vec<Candidate> = entries
        .iter()
        .flat_map(|e| candidates_of(e, &named))
        .collect();
    // `accepts` is asked only about the candidates that match, once per entry.
    let mut cache: FxHashMap<String, bool> = FxHashMap::default();
    let mut hits = Vec::new();
    for fuzzy in [INSERTIONS, TYPOS] {
        let mut found: Vec<(usize, Vec<usize>, u8)> = Vec::new();
        for (ci, ranges, tier) in rank(&fuzzy, &candidates, query) {
            let candidate = &candidates[ci];
            let named_in_place = candidate.options.iter().all(|o| {
                ranges
                    .chunks(2)
                    .any(|pair| pair[0] >= o.in_name && pair[0] < o.in_name + o.length)
            });
            if !named_in_place {
                continue;
            }
            let acceptable = candidate.options.is_empty()
                || *cache
                    .entry(candidate.entry.key.clone())
                    .or_insert_with(|| accepts(&candidate.entry));
            if acceptable {
                found.push((ci, ranges, tier));
            }
        }
        found.sort_by_key(|h| h.2);
        hits.extend(found);
    }

    let mut results: Vec<(String, SearchResult, usize)> = Vec::new();
    let mut index: FxHashMap<String, usize> = FxHashMap::default();
    for (ci, ranges, _) in hits {
        let candidate = &candidates[ci];
        let picked = candidate.options.len();
        let result = result_of(candidate, &ranges);
        match index.get(&candidate.key) {
            Some(&at) => {
                if picked > results[at].2 {
                    results[at] = (candidate.key.clone(), result, picked);
                }
            }
            None => {
                index.insert(candidate.key.clone(), results.len());
                results.push((candidate.key.clone(), result, picked));
            }
        }
    }
    results.into_iter().map(|(_, r, _)| r).collect()
}

/// The result a candidate stands for, its ranges split between label and alias.
fn result_of(candidate: &Candidate, ranges: &[usize]) -> SearchResult {
    let mut label_ranges = Vec::new();
    let mut alias_ranges = Vec::new();
    for pair in ranges.chunks(2) {
        let [start, end] = *pair else {
            continue;
        };
        if let Some(o) = candidate
            .options
            .iter()
            .find(|o| start >= o.in_name && start < o.in_name + o.length)
        {
            label_ranges.push((start - o.in_name + o.in_label, end - o.in_name + o.in_label));
        } else if let Some(alias) = &candidate.alias {
            alias_ranges.push((start, end.min(alias.len())));
        } else {
            label_ranges.push((start, end));
        }
    }
    SearchResult {
        entry: candidate.entry.clone(),
        alias: candidate.alias.clone(),
        label_ranges,
        alias_ranges,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::FRAG_OUTPUT;

    fn entries() -> Vec<AddMenuEntry> {
        add_menu_entries(&GraphModel::default())
    }

    fn found(query: &str) -> Vec<String> {
        search_entries(&entries(), query, &|_| true)
            .into_iter()
            .map(|r| r.entry.label)
            .collect()
    }

    #[test]
    fn entries_are_grouped_in_menu_order() {
        let e = entries();
        assert!(e.iter().any(|e| e.label == "Repeat Zone"));
        let headings: Vec<_> = group_by_heading(&e).into_iter().map(|(h, _)| h).collect();
        assert_eq!(headings.first().map(String::as_str), Some("Input"));
        assert!(!e.iter().any(|e| e.disabled));
    }

    #[test]
    fn search_finds_by_label_alias_and_skipped_letters() {
        assert!(found("smoothstep").iter().any(|l| l.contains("Smoothstep")));
        assert!(found("smst").iter().any(|l| l.contains("Smoothstep")));
        assert!(found("loop").contains(&"Repeat Zone".to_owned()));
    }

    #[test]
    fn search_tolerates_a_typo() {
        assert!(found("smoth").iter().any(|l| l.contains("Smoothstep")));
    }

    #[test]
    fn search_picks_named_options() {
        let hits = found("value vec2i");
        assert!(hits.contains(&"Declare vec2i".to_owned()), "{hits:?}");
    }

    #[test]
    fn highlights_stay_inside_the_displayed_text() {
        for query in [
            "value vec2i",
            "declare vec3f",
            "math f32",
            "mix vec4f",
            "a b c d",
        ] {
            for hit in search_entries(&entries(), query, &|_| true) {
                for &(start, end) in &hit.label_ranges {
                    assert!(
                        hit.entry.label.get(start..end).is_some(),
                        "{query}: {start}..{end} in {:?}",
                        hit.entry.label
                    );
                }
                if let Some(alias) = &hit.alias {
                    for &(start, end) in &hit.alias_ranges {
                        assert!(
                            alias.get(start..end).is_some(),
                            "{query}: {start}..{end} in {alias:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn empty_query_finds_nothing() {
        assert!(found("  ").is_empty());
    }

    #[test]
    fn adding_a_node_entry_creates_it() {
        let mut model = GraphModel::default();
        let entry = entries().into_iter().find(|e| e.label == "Time").unwrap();
        let id = add_entry(&mut model, &entry, Point::new(1.0, 2.0)).unwrap();
        assert!(model.node(&id).is_some());
    }

    #[test]
    fn dropped_links_only_offer_nodes_that_can_take_them() {
        let model = GraphModel::default();
        let output = model
            .root()
            .nodes()
            .iter()
            .find(|n| n.is(FRAG_OUTPUT))
            .unwrap()
            .id
            .clone();
        let input = model.resolve_node_inputs(&output)[0].id.clone();
        let pending = Pending {
            node: output,
            handle: input,
            from_output: false,
        };
        let offered = connectable_entries(&model, &entries(), &pending);
        assert!(!offered.is_empty());
        assert!(
            entries()
                .iter()
                .any(|e| !offered.iter().any(|o| o.key == e.key)),
            "some entry can't take the link"
        );
    }

    #[test]
    fn developer_tool_nodes_are_listed_only_with_developer_tools() {
        let model = GraphModel::default();
        let keys = |dev: bool| -> Vec<String> {
            add_menu_entries_with(&model, dev)
                .into_iter()
                .map(|e| e.key)
                .collect()
        };
        let dev_keys = ["node:test-invalid-wgsl", "node:test-runtime-error"];
        let off = keys(false);
        let on = keys(true);
        for key in dev_keys {
            assert!(!off.iter().any(|k| k == key), "{key} is hidden by default");
            assert!(
                on.iter().any(|k| k == key),
                "{key} is listed with developer tools"
            );
        }
        assert!(off.iter().any(|k| k == "node:add"));
        assert_eq!(
            keys(false),
            add_menu_entries(&model)
                .into_iter()
                .map(|e| e.key)
                .collect::<Vec<_>>()
        );
    }
}
