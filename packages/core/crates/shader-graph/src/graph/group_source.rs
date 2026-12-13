//! Writes a group as the TypeScript that defines it, the facade's `defineGroup`
//! calls in the order the builder made the group's nodes. Running the source
//! gives back the same definition: node, link and socket ids come from the order
//! of the calls, so they match, and so does the version.
//!
//! The order is read off the document: a node is created when its statement runs,
//! and a literal for a variadic input creates its Declare right after the node
//! that takes it, as the builder does. Group Input and Group Output nodes are
//! made where they're first used, and the branch reroutes the builder adds to a
//! fan-out are left out, since running the source adds them again.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

use serde_json::Value;

use crate::enums::{
    CASES_FAMILY, MATCH, MATCH_SELECTOR, WIDTH_SWITCH, WIDTH_SWITCH_VALUE, case_handle,
};
use crate::graph::{
    GROUP_INPUT, GROUP_OUTPUT, GraphDocument, GraphEdge, GraphNode, GroupWidget, LAYOUT_FRAME,
    NODE_GROUP, REROUTE,
};
use crate::library;
use crate::nodes::{
    DEFAULT_RENDER_FORMAT, INDEX_SWITCH, INDEX_SWITCH_INDEX, RENDER_LIKE, RENDER_PIXELS,
    RENDER_SCALE, RENDER_TEXTURE, registered,
};
use crate::passes::item_size_handles;
use crate::types::{
    Handle, HandleType, InputValue, NodeData, ScalarValue, TypeVariable, WgslType, ZoneItem,
    toggle_variants,
};
use crate::zones::{
    DELTA_TIME_HANDLE, ITERATION_HANDLE, ITERATIONS_HANDLE, ZoneKind, is_zone_input,
    is_zone_output, zone_kind_of,
};

/// What a group is called in its menus: the metadata its definition file keeps
/// beside the definition.
pub struct GroupMeta<'a> {
    /// The bare id, without a version.
    pub id: &'a str,
    pub label: &'a str,
    pub category: &'a str,
    pub aliases: &'a [String],
    pub section: &'a [String],
    pub search_section: Option<&'a str>,
}

/// Finds the definition of a group by its ref.
pub type Lookup<'a> = &'a dyn Fn(&str) -> Option<&'a GraphDocument>;

/// The TypeScript source of the group `meta` with definition `doc`. Groups it
/// calls that aren't in the standard library are defined in the same source,
/// before it. Errors name what the source can't say yet.
pub fn group_as_typescript<'a>(
    meta: &GroupMeta<'_>,
    doc: &'a GraphDocument,
    lookup: Lookup<'a>,
) -> Result<String, String> {
    let mut shared = Shared {
        lookup,
        names: HashSet::new(),
        callees: HashMap::new(),
        preamble: String::new(),
        uses_types: false,
        uses_library: false,
    };
    let name = shared.alloc(meta.id);
    let definition = define(&mut shared, meta, doc, &name, true)?;
    let mut imports = vec!["defineGroup"];
    if shared.uses_library {
        imports.push("libraryGroup");
    }
    if shared.uses_types {
        imports.push("types");
    }
    let mut file = format!("import {{ {} }} from \"$core\";\n\n", imports.join(", "));
    file.push_str(&shared.preamble);
    file.push_str(&definition);
    Ok(file)
}

/// What every definition of one source shares: the names it has used, and the
/// callees it has defined.
struct Shared<'a> {
    lookup: Lookup<'a>,
    names: HashSet<String>,
    /// The variable each called group's ref is bound to.
    callees: HashMap<String, String>,
    /// The definitions of the groups the source calls, dependencies first.
    preamble: String,
    uses_types: bool,
    uses_library: bool,
}

const RESERVED: &[&str] = &[
    "g",
    "types",
    "defineGroup",
    "libraryGroup",
    "arguments",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "eval",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "interface",
    "let",
    "new",
    "null",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
    "undefined",
    "NaN",
    "Infinity",
];

impl Shared<'_> {
    /// A name nothing else in the source uses, from `base` in camel case.
    fn alloc(&mut self, base: &str) -> String {
        let stem = camel(base);
        let mut name = stem.clone();
        let mut n = 2;
        while RESERVED.contains(&name.as_str()) || self.names.contains(&name) {
            name = format!("{stem}{n}");
            n += 1;
        }
        self.names.insert(name.clone());
        name
    }
}

/// Defines a group as `const name = defineGroup(...)`, or `export const` when it
/// is the source's own. Its callees are written to the preamble first.
fn define<'a>(
    shared: &mut Shared<'a>,
    meta: &GroupMeta<'_>,
    doc: &'a GraphDocument,
    name: &str,
    exported: bool,
) -> Result<String, String> {
    let mut body = Body::new(shared, doc)?;
    body.write()?;
    let mut text = String::new();
    let keyword = if exported { "export const" } else { "const" };
    let _ = writeln!(text, "{keyword} {name} = defineGroup(");
    text.push_str("\t{\n");
    let _ = writeln!(text, "\t\tid: {},", js(meta.id));
    let _ = writeln!(text, "\t\tlabel: {},", js(meta.label));
    let _ = writeln!(text, "\t\tcategory: {},", js(meta.category));
    if !meta.aliases.is_empty() {
        let aliases: Vec<String> = meta.aliases.iter().map(|a| js(a)).collect();
        let _ = writeln!(text, "\t\taliases: [{}],", aliases.join(", "));
    }
    if !meta.section.is_empty() {
        let section: Vec<String> = meta.section.iter().map(|s| js(s)).collect();
        let _ = writeln!(text, "\t\tsection: [{}],", section.join(", "));
    }
    if let Some(search) = meta.search_section {
        let _ = writeln!(text, "\t\tsearchSection: {},", js(search));
    }
    if let Some(widget) = &doc.widget {
        let widget = body.widget(widget)?;
        let _ = writeln!(text, "\t\twidget: {widget},");
    }
    text.push_str("\t},\n\t(g) => {\n");
    text.push_str(&body.out);
    text.push_str("\t},\n);\n\n");
    Ok(text)
}

/// The kind a node has as the source writes it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// A Group Input, or a branch reroute the builder adds again.
    Skip,
    /// A Group Output node: its outputs are given where it sits.
    Outputs,
    Frame,
    Zone(ZoneKind),
    Wireless,
    Declare,
    Call,
    Match,
    WidthSwitch,
    IndexSwitch,
    RenderTexture,
    Generic,
}

/// One definition's text, and what it needs to be read.
struct Body<'a, 'b> {
    shared: &'b mut Shared<'a>,
    doc: &'a GraphDocument,
    nodes: &'a [GraphNode],
    index: HashMap<&'a str, usize>,
    /// The edges into each node, in the order the document has them.
    incoming: Vec<Vec<&'a GraphEdge>>,
    /// The handles of each node that an edge leaves.
    used: Vec<BTreeSet<&'a str>>,
    /// The frame node each node is in, by index.
    frame_of: Vec<Option<usize>>,
    /// Whether each Declare is the literal a variadic input makes.
    auto: Vec<bool>,
    /// The variable each emitted socket is bound to, by node and handle.
    sockets: HashMap<(usize, &'a str), String>,
    /// The variable of each group input, by handle id.
    inputs: HashMap<&'a str, String>,
    /// The outputs still to write, as `(position, index into doc.outputs)`: each
    /// goes after the later of its Group Output node and its source.
    pending: Vec<(usize, usize)>,
    /// The variable of each type variable, by id.
    variables: HashMap<&'a str, String>,
    /// The edges each node is the source of.
    outgoing: Vec<Vec<&'a GraphEdge>>,
    /// Nodes whose variables are declared before the frame they sit in, because a node outside it reads them.
    hoisted: HashSet<usize>,
    out: String,
}

impl<'a, 'b> Body<'a, 'b> {
    fn new(shared: &'b mut Shared<'a>, doc: &'a GraphDocument) -> Result<Self, String> {
        let nodes = doc.nodes();
        let index: HashMap<&str, usize> = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id.as_str(), i))
            .collect();
        let mut incoming: Vec<Vec<&GraphEdge>> = vec![Vec::new(); nodes.len()];
        let mut used: Vec<BTreeSet<&str>> = vec![BTreeSet::new(); nodes.len()];
        for edge in doc.edges() {
            let (Some(&source), Some(&target)) = (
                index.get(edge.source.as_str()),
                index.get(edge.target.as_str()),
            ) else {
                return Err(format!(
                    "the link {} joins a node that isn't in the group",
                    edge.id
                ));
            };
            incoming[target].push(edge);
            used[source].insert(edge.source_handle.as_str());
        }
        let mut frame_of = Vec::with_capacity(nodes.len());
        for node in nodes {
            let frame = match &node.frame {
                Some(id) => Some(*index.get(id.as_str()).ok_or_else(|| {
                    format!("node {} is in a frame that isn't in the group", node.id)
                })?),
                None => None,
            };
            frame_of.push(frame);
        }
        let mut body = Body {
            shared,
            doc,
            nodes,
            index,
            incoming,
            used,
            frame_of,
            auto: vec![false; nodes.len()],
            sockets: HashMap::new(),
            inputs: HashMap::new(),
            pending: Vec::new(),
            variables: HashMap::new(),
            outgoing: Vec::new(),
            hoisted: HashSet::new(),
            out: String::new(),
        };
        body.outgoing = vec![Vec::new(); nodes.len()];
        for edge in doc.edges() {
            let source = body.index[edge.source.as_str()];
            body.outgoing[source].push(edge);
        }
        for i in 0..nodes.len() {
            body.auto[i] = body.is_auto_literal(i);
        }
        for (oi, output) in doc.outputs.iter().enumerate() {
            let home = (0..nodes.len()).find(|&j| {
                nodes[j].is(GROUP_OUTPUT)
                    && (body.incoming[j]
                        .iter()
                        .any(|e| e.target_handle == output.id)
                        || nodes[j].data.values.contains_key(&output.id))
            });
            let Some(home) = home else {
                return Err(format!("output \"{}\" has no source", output.id));
            };
            let edge = body.incoming[home]
                .iter()
                .find(|e| e.target_handle == output.id)
                .copied();
            let position = match edge {
                Some(edge) => home.max(body.source_index(edge)),
                None => home,
            };
            body.pending.push((position, oi));
        }
        // Outputs are called in the order the list holds them, so none is written before the one before it.
        let mut latest = 0;
        for (position, _) in &mut body.pending {
            latest = latest.max(*position);
            *position = latest;
        }
        Ok(body)
    }

    fn line(&mut self, depth: usize, text: &str) {
        for _ in 0..depth {
            self.out.push('\t');
        }
        self.out.push_str(text);
        self.out.push('\n');
    }

    /// The whole body: type variables, inputs, then every node in order.
    fn write(&mut self) -> Result<(), String> {
        let doc = self.doc;
        for variable in &doc.type_variables {
            self.type_variable(variable)?;
        }
        for input in &doc.inputs {
            self.input(input)?;
        }
        let end = self.nodes.len();
        self.range(0, end, 2)?;
        if let Some((_, oi)) = self.pending.first() {
            return Err(format!(
                "output \"{}\" is never written",
                self.doc.outputs[*oi].id
            ));
        }
        Ok(())
    }

    fn type_variable(&mut self, variable: &'a TypeVariable) -> Result<(), String> {
        let key = variable
            .key
            .clone()
            .unwrap_or_else(|| camel(&variable.name));
        let name = self.shared.alloc(&key);
        let types: Vec<String> = variable.types.iter().map(|t| self.type_expr(*t)).collect();
        self.line(
            2,
            &format!(
                "const {name} = g.typeVariable({}, {}, [{}]);",
                js(&key),
                js(&variable.name),
                types.join(", ")
            ),
        );
        self.variables.insert(&variable.id, name);
        Ok(())
    }

    fn input(&mut self, handle: &'a Handle<HandleType>) -> Result<(), String> {
        let key = handle.key.clone().unwrap_or_else(|| handle.id.clone());
        let name = self.shared.alloc(&key);
        let mut fields: Vec<String> = Vec::new();
        if handle.label != key {
            fields.push(format!("label: {}", js(&handle.label)));
        }
        let call = match &handle.variants {
            Some(variants) => {
                let initial = self
                    .doc
                    .defaults
                    .get(&handle.id)
                    .ok_or_else(|| format!("enum input \"{key}\" has no initial value"))?;
                if handle.ty != HandleType::Fixed(WgslType::Bool) {
                    fields.push(format!("variants: {}", self.variants(variants)?));
                }
                let method = if *variants == toggle_variants() {
                    fields.push(format!("initial: {}", initial.component(0) != 0.0));
                    "toggleInput"
                } else {
                    fields.push(format!("initial: {}", literal(initial)?));
                    "enumInput"
                };
                if *variants == toggle_variants() && handle.ty != HandleType::Fixed(WgslType::Bool)
                {
                    return Err(format!("toggle \"{key}\" isn't a bool"));
                }
                method
            }
            None => {
                if let Some(default) = self.doc.defaults.get(&handle.id) {
                    fields.push(format!("default: {}", literal(default)?));
                }
                fields.push(format!("type: {}", self.handle_type(&handle.ty)?));
                "input"
            }
        };
        self.common_input_fields(handle, &mut fields)?;
        let options = if fields.is_empty() {
            "{}".to_owned()
        } else {
            format!("{{ {} }}", fields.join(", "))
        };
        self.line(
            2,
            &format!("const {name} = g.{call}({}, {options});", js(&key)),
        );
        self.inputs.insert(&handle.id, name);
        Ok(())
    }

    /// The fields every input takes beyond its kind: its limits, what shows it, and its display.
    fn common_input_fields(
        &mut self,
        handle: &Handle<HandleType>,
        fields: &mut Vec<String>,
    ) -> Result<(), String> {
        if let Some(min) = handle.min {
            fields.push(format!("min: {}", number(min)?));
        }
        if let Some(max) = handle.max {
            fields.push(format!("max: {}", number(max)?));
        }
        if let Some(owner) = &handle.owner {
            let input = self.inputs.get(owner.enum_id.as_str()).ok_or_else(|| {
                format!(
                    "\"{}\" is shown by an input that isn't before it",
                    handle.id
                )
            })?;
            fields.push(format!(
                "owner: {{ input: {input}, value: {} }}",
                owner.value
            ));
        }
        if let Some(owner) = &handle.type_owner {
            let variable = self.variable(&owner.variable)?;
            let types: Vec<String> = owner.types.iter().map(|t| self.type_expr(*t)).collect();
            fields.push(format!(
                "typeOwner: {{ variable: {variable}, types: [{}] }}",
                types.join(", ")
            ));
        }
        if let Some(by) = &handle.variants_by {
            fields.push(format!("variantsBy: {}", self.variable(by)?));
        }
        if handle.compiled == Some(true) {
            fields.push("compiled: true".to_owned());
        }
        if let Some(display) = handle.display {
            let display = serde_json::to_value(display).map_err(|e| e.to_string())?;
            fields.push(format!("display: {}", js_value(&display)));
        }
        Ok(())
    }

    fn variants(&mut self, variants: &[crate::types::EnumVariant]) -> Result<String, String> {
        let mut items = Vec::with_capacity(variants.len());
        for variant in variants {
            let mut fields = vec![
                format!("value: {}", variant.value),
                format!("label: {}", js(&variant.label)),
            ];
            if let Some(types) = &variant.types {
                let types: Vec<String> = types.iter().map(|t| self.type_expr(*t)).collect();
                fields.push(format!("types: [{}]", types.join(", ")));
            }
            items.push(format!("{{ {} }}", fields.join(", ")));
        }
        Ok(format!("[{}]", items.join(", ")))
    }

    fn handle_type(&mut self, ty: &HandleType) -> Result<String, String> {
        match ty {
            HandleType::Fixed(ty) => Ok(self.type_expr(*ty)),
            HandleType::Variable { variable } => self.variable(variable),
            HandleType::Inferred => Err("a group input has no type".to_owned()),
        }
    }

    fn variable(&self, id: &str) -> Result<String, String> {
        self.variables
            .get(id)
            .cloned()
            .ok_or_else(|| format!("type variable {id} isn't defined before its use"))
    }

    fn type_expr(&mut self, ty: WgslType) -> String {
        self.shared.uses_types = true;
        format!("types.{}", type_name(ty))
    }

    /// Writes the statements for the nodes in `from..to`, at `depth`.
    fn range(&mut self, from: usize, to: usize, depth: usize) -> Result<(), String> {
        let mut i = from;
        while i < to {
            let next = match self.kind(i)? {
                Kind::Frame => self.frame(i, to, depth)?,
                Kind::Zone(kind) => self.zone(i, to, depth, kind)?,
                _ => {
                    self.node(i, depth)?;
                    i + 1
                }
            };
            self.emit_outputs(i, next, depth)?;
            i = next;
        }
        Ok(())
    }

    /// Writes the outputs whose position is in `from..to`, in document order.
    fn emit_outputs(&mut self, from: usize, to: usize, depth: usize) -> Result<(), String> {
        while let Some(&(position, oi)) = self.pending.first() {
            if position < from || position >= to {
                break;
            }
            self.pending.remove(0);
            self.output(oi, depth)?;
        }
        Ok(())
    }

    fn kind(&self, i: usize) -> Result<Kind, String> {
        let node = &self.nodes[i];
        let ty = node.node_type.as_str();
        Ok(match ty {
            GROUP_INPUT => Kind::Skip,
            GROUP_OUTPUT => Kind::Outputs,
            LAYOUT_FRAME => Kind::Frame,
            REROUTE => {
                if node.data.label.is_some() {
                    Kind::Wireless
                } else {
                    Kind::Skip
                }
            }
            "declare" => Kind::Declare,
            NODE_GROUP => Kind::Call,
            MATCH => Kind::Match,
            WIDTH_SWITCH => Kind::WidthSwitch,
            INDEX_SWITCH => Kind::IndexSwitch,
            RENDER_TEXTURE => Kind::RenderTexture,
            _ if is_zone_output(ty) => match zone_kind_of(ty) {
                Some(kind) => Kind::Zone(kind),
                None => return Err(format!("zone node {ty} has no kind")),
            },
            _ if is_zone_input(ty) => {
                return Err(format!("zone input {} has no output", node.id));
            }
            _ if registered(ty).is_some() => Kind::Generic,
            _ => return Err(format!("a {ty} node can't be written yet")),
        })
    }

    /// The nodes a node's links reach, passing through unlabelled reroutes.
    fn consumers(&self, node: usize) -> Vec<usize> {
        let mut found = Vec::new();
        for edge in &self.outgoing[node] {
            let target = self.index[edge.target.as_str()];
            let t = &self.nodes[target];
            if t.is(REROUTE) && t.data.label.is_none() {
                found.extend(self.consumers(target));
            } else {
                found.push(target);
            }
        }
        found
    }

    /// Declares, before frame `f`, the variables of the nodes inside it that a node
    /// outside it reads. Their statements then assign rather than declare.
    fn hoist(&mut self, f: usize, end: usize, depth: usize) {
        let mut declared = Vec::new();
        for j in f + 1..end {
            if self.hoisted.contains(&j) || self.used[j].is_empty() {
                continue;
            }
            let reached_outside = self.consumers(j).into_iter().any(|c| !self.inside(c, f));
            if !reached_outside {
                continue;
            }
            self.hoisted.insert(j);
            // The primary output is the node's own variable, so it's declared too.
            let mut handles: BTreeSet<&'a str> = self.used[j].clone();
            handles.extend(self.primary_output(j));
            for handle in handles {
                let base = self.label_or(j, handle);
                let name = self.shared.alloc(&base);
                self.sockets.insert((j, handle), name.clone());
                declared.push(name);
            }
        }
        if !declared.is_empty() {
            self.line(depth, &format!("let {};", declared.join(", ")));
        }
    }

    /// The end of the frame `f`'s nodes, which run to the first node outside it.
    fn frame_end(&self, f: usize, limit: usize) -> usize {
        // A group boundary belongs to the top-level frame, so it doesn't end a
        // nested frame: the nodes after it may still be in this one.
        let mut j = f + 1;
        while j < limit && (self.inside(j, f) || self.is_boundary_of(j, f)) {
            j += 1;
        }
        j
    }

    /// Whether node `j` is a group boundary made in the top-level frame that frame `f` is in.
    fn is_boundary_of(&self, j: usize, f: usize) -> bool {
        let boundary = self.nodes[j].is(GROUP_INPUT) || self.nodes[j].is(GROUP_OUTPUT);
        boundary && self.frame_of[j].is_some_and(|t| t == f || self.inside(f, t))
    }

    fn inside(&self, node: usize, frame: usize) -> bool {
        let mut current = self.frame_of[node];
        while let Some(f) = current {
            if f == frame {
                return true;
            }
            current = self.frame_of[f];
        }
        false
    }

    fn frame(&mut self, f: usize, limit: usize, depth: usize) -> Result<usize, String> {
        let node = &self.nodes[f];
        if node.data.tint.is_some() {
            return Err("a frame's tint can't be written yet".to_owned());
        }
        let label = node
            .data
            .label
            .clone()
            .ok_or_else(|| format!("frame {} has no label", node.id))?;
        let mut options = format!("label: {}", js(&label));
        if let Some(note) = &node.data.note {
            let _ = write!(options, ", note: {}", js(note));
        }
        let end = self.frame_end(f, limit);
        self.hoist(f, end, depth);
        self.line(depth, &format!("g.frame({{ {options} }}, () => {{"));
        self.range(f + 1, end, depth + 1)?;
        self.line(depth, "});");
        Ok(end)
    }

    /// Writes the zone whose output node is `z`: its items, its body, and what its
    /// items become. Its body runs to the last node its nodes take a link from.
    fn zone(
        &mut self,
        z: usize,
        limit: usize,
        depth: usize,
        kind: ZoneKind,
    ) -> Result<usize, String> {
        let input = z + 1;
        let output_node = &self.nodes[z];
        let paired = self
            .nodes
            .get(input)
            .filter(|n| is_zone_input(&n.node_type))
            .and_then(|n| n.data.paired_output.as_deref());
        if paired != Some(output_node.id.as_str()) {
            return Err(format!("zone {} has no input after it", output_node.id));
        }
        if output_node.data.max_iterations.is_some() {
            return Err("a zone's max iterations can't be written yet".to_owned());
        }
        let nodes: &'a [GraphNode] = self.nodes;
        let items: &'a [ZoneItem] = nodes[z].data.items.as_deref().unwrap_or(&[]);
        // The body is everything upstream of the zone's links: the latest node of
        // that closure is the last one the body creates, nested zones included.
        let mut last = input;
        let mut seen = HashSet::new();
        let mut stack = vec![z, input];
        while let Some(node) = stack.pop() {
            for edge in self.incoming[node].clone() {
                let source = self.source_index(edge);
                if source > input && source < limit && seen.insert(source) {
                    last = last.max(source);
                    stack.push(source);
                }
            }
        }
        let end = last + 1;

        let (method, clock) = match kind {
            ZoneKind::Repeat => ("repeat", ITERATION_HANDLE),
            ZoneKind::Passes => ("passes", ITERATION_HANDLE),
            ZoneKind::Simulation => ("simulation", DELTA_TIME_HANDLE),
        };
        let iterations = if kind == ZoneKind::Simulation {
            None
        } else {
            Some(self.single_operand(input, ITERATIONS_HANDLE, "iterations")?)
        };
        let var = self.shared.alloc(method);
        let param = self.shared.alloc("loop");
        self.sockets
            .insert((input, clock), format!("{param}.iteration"));
        let head = match iterations {
            Some(iterations) => format!("const {var} = g.{method}({iterations}, ({param}) => {{"),
            None => format!("const {var} = g.{method}(({param}) => {{"),
        };
        self.line(depth, &head);

        let mut cursor = z + 2;
        for item in items {
            let handles = item_size_handles(&item.id);
            let mut need: Option<usize> = None;
            for node in [z, input] {
                for edge in self.incoming[node].clone() {
                    let sizes = [&handles.scale, &handles.like, &handles.pixels];
                    if sizes.contains(&&edge.target_handle) {
                        let source = self.source_index(edge);
                        if source >= cursor && source < end {
                            need = Some(need.map_or(source, |n: usize| n.max(source)));
                        }
                    }
                }
            }
            if let Some(need) = need {
                self.range(cursor, need + 1, depth + 1)?;
                cursor = need + 1;
            }
            let size = self.item_size(z, &handles)?;
            let initial = self.single_operand(input, &item.id, "an item's initial value")?;
            let state = self.shared.alloc(&item.label);
            let mut fields = vec![
                format!("label: {}", js(&item.label)),
                format!("type: {}", self.handle_type(&item.ty)?),
            ];
            if let Some(format) = &item.format {
                fields.push(format!("format: {}", js(format)));
            }
            if let Some(size) = size {
                fields.push(format!("size: {size}"));
            }
            fields.push(format!("initial: {initial}"));
            self.line(
                depth + 1,
                &format!("const {state} = {param}.item({{ {} }});", fields.join(", ")),
            );
            self.sockets.insert((input, &item.id), state);
        }
        self.range(cursor, end, depth + 1)?;
        for item in items {
            let next = self.single_operand(z, &item.id, "the next value of an item")?;
            self.line(
                depth + 1,
                &format!("{param}.set({}, {next});", js(&item.label)),
            );
        }
        self.line(depth, "});");
        for item in items {
            if self.used[z].contains(item.id.as_str()) {
                let name = self.name_of(z, &item.id, &item.label);
                let keyword = self.keyword(z);
                self.line(
                    depth,
                    &format!("{keyword}{name} = {var}.get({});", js(&item.label)),
                );
                self.sockets.insert((z, &item.id), name);
            }
        }
        Ok(end)
    }

    /// The size argument of a zone item, read from the zone's nodes.
    fn item_size(
        &mut self,
        z: usize,
        handles: &crate::passes::SizeHandles,
    ) -> Result<Option<String>, String> {
        let scale = self.optional_operand(z, &handles.scale)?;
        let like = self.optional_operand(z, &handles.like)?;
        let pixels = self.optional_operand(z, &handles.pixels)?;
        let input = z + 1;
        let scale = scale.or(self.optional_operand(input, &handles.scale)?);
        let like = like.or(self.optional_operand(input, &handles.like)?);
        let pixels = pixels.or(self.optional_operand(input, &handles.pixels)?);
        Ok(match (scale, pixels) {
            (Some(scale), None) => Some(match like {
                Some(like) => format!("{{ scale: {scale}, like: {like} }}"),
                None => format!("{{ scale: {scale} }}"),
            }),
            (None, Some(pixels)) => Some(format!("{{ pixels: {pixels} }}")),
            (None, None) => None,
            (Some(_), Some(_)) => return Err("a zone item has both a scale and pixels".to_owned()),
        })
    }

    /// A node's statements. A Declare that a variadic input makes is written where it's used.
    fn node(&mut self, i: usize, depth: usize) -> Result<(), String> {
        match self.kind(i)? {
            Kind::Skip => Ok(()),
            Kind::Outputs => Ok(()),
            Kind::Declare if self.auto[i] => Ok(()),
            Kind::Declare => self.constant(i, depth),
            Kind::Wireless => self.wireless(i, depth),
            Kind::Call => self.call(i, depth),
            Kind::Match => self.match_node(i, depth),
            Kind::WidthSwitch => self.width_switch(i, depth),
            Kind::IndexSwitch => self.index_switch(i, depth),
            Kind::RenderTexture => self.render_texture(i, depth),
            Kind::Generic => self.generic(i, depth),
            Kind::Frame | Kind::Zone(_) => Err("a frame or zone reached node()".to_owned()),
        }
    }

    fn output(&mut self, oi: usize, depth: usize) -> Result<(), String> {
        let home = self.home_of(oi)?;
        let output = &self.doc.outputs[oi];
        let source = self.single_operand(home, &output.id, "an output")?;
        let mut fields = Vec::new();
        match &output.ty {
            HandleType::Inferred => {}
            ty => fields.push(format!("type: {}", self.handle_type(ty)?)),
        }
        if output.label != output.id {
            fields.push(format!("label: {}", js(&output.label)));
        }
        let options = if fields.is_empty() {
            "{}".to_owned()
        } else {
            format!("{{ {} }}", fields.join(", "))
        };
        let key = output.key.clone().unwrap_or_else(|| output.id.clone());
        self.line(
            depth,
            &format!("g.output({}, {source}, {options});", js(&key)),
        );
        Ok(())
    }

    /// The Group Output node an output's link or value is in.
    fn home_of(&self, oi: usize) -> Result<usize, String> {
        let output = &self.doc.outputs[oi];
        (0..self.nodes.len())
            .find(|&j| {
                self.nodes[j].is(GROUP_OUTPUT)
                    && (self.incoming[j]
                        .iter()
                        .any(|e| e.target_handle == output.id)
                        || self.nodes[j].data.values.contains_key(&output.id))
            })
            .ok_or_else(|| format!("output \"{}\" has no source", output.id))
    }

    fn wireless(&mut self, i: usize, depth: usize) -> Result<(), String> {
        let node = &self.nodes[i];
        if node.data.hide_links != Some(true) {
            return Err("a labelled reroute that shows its links can't be written yet".to_owned());
        }
        let label = node.data.label.clone().unwrap_or_default();
        let source = self.single_operand(i, "in", "a reroute")?;
        let expr = format!("g.wireless({}, {source})", js(&label));
        self.bind(i, depth, &expr, "wireless")
    }

    /// Binds a node's primary output to `name` when something uses it, and the
    /// other outputs that are used. Otherwise the call stands alone.
    fn bind(&mut self, i: usize, depth: usize, expr: &str, base: &str) -> Result<(), String> {
        let primary = self.primary_output(i);
        let used: Vec<&'a str> = self.used[i].iter().copied().collect();
        let keyword = self.keyword(i);
        match primary {
            Some(primary) if !used.is_empty() => {
                let name = self.name_of(i, primary, &self.label_or(i, base));
                self.line(depth, &format!("{keyword}{name} = {expr};"));
                self.sockets.insert((i, primary), name.clone());
                for handle in used {
                    if handle == primary {
                        continue;
                    }
                    let other = self.name_of(i, handle, handle);
                    self.line(
                        depth,
                        &format!("{keyword}{other} = g.out({name}, {});", js(handle)),
                    );
                    self.sockets.insert((i, handle), other);
                }
            }
            _ => self.line(depth, &format!("{expr};")),
        }
        Ok(())
    }

    /// The keyword a node's variables are declared with: none when they're hoisted.
    fn keyword(&self, i: usize) -> &'static str {
        if self.hoisted.contains(&i) {
            ""
        } else {
            "const "
        }
    }

    /// The variable a socket of node `i` is bound to: the one hoisting gave it, or a new one.
    fn name_of(&mut self, i: usize, handle: &str, base: &str) -> String {
        match self.sockets.get(&(i, handle)) {
            Some(name) if self.hoisted.contains(&i) => name.clone(),
            _ => self.shared.alloc(base),
        }
    }

    fn label_or(&self, i: usize, base: &str) -> String {
        self.nodes[i]
            .data
            .label
            .clone()
            .unwrap_or_else(|| base.to_owned())
    }

    fn primary_output(&self, i: usize) -> Option<&'a str> {
        let node = &self.nodes[i];
        let ty = node.node_type.as_str();
        if let Some(descriptor) = registered(ty) {
            return descriptor.outputs.first().map(|o| o.id.as_str()).map(|id| {
                // The descriptor's id outlives this borrow: the node type's own table.
                Box::leak(id.to_owned().into_boxed_str()) as &str
            });
        }
        match ty {
            REROUTE => Some("out"),
            "declare" | NODE_GROUP | MATCH | WIDTH_SWITCH | INDEX_SWITCH | RENDER_TEXTURE => {
                Some("out")
            }
            _ => None,
        }
    }

    fn constant(&mut self, i: usize, depth: usize) -> Result<(), String> {
        let node = &self.nodes[i];
        let ty = node
            .data
            .types
            .get("declare")
            .copied()
            .ok_or_else(|| format!("declare {} has no type", node.id))?;
        if node.data.types.len() != 1
            || node.data.settings.len() + usize::from(node.data.label.is_some()) > 0
        {
            return Err(format!(
                "declare {} has settings the source can't write",
                node.id
            ));
        }
        let components = ["x", "y", "z", "w"];
        let stored: Vec<Option<ScalarValue>> = components
            .iter()
            .map(|c| self.nodes[i].data.values.get(*c).and_then(component_scalar))
            .collect();
        let linked: Vec<bool> = components
            .iter()
            .map(|c| self.incoming[i].iter().any(|e| e.target_handle == *c))
            .collect();
        let expr = if linked.iter().all(|l| !l)
            && stored.iter().all(Option::is_some)
            && stored.windows(2).all(|w| w[0] == w[1])
        {
            let value = self.nodes[i].data.values["x"];
            format!("g.constant({}, {})", self.type_expr(ty), literal(&value)?)
        } else {
            let mut parts = Vec::new();
            let mut gap = false;
            for (k, c) in components.iter().enumerate() {
                let part = if linked[k] {
                    Some(self.single_operand(i, c, "a component")?)
                } else if let Some(value) = self.nodes[i].data.values.get(*c).cloned() {
                    Some(literal(&value)?)
                } else {
                    None
                };
                match part {
                    Some(part) if !gap => parts.push(part),
                    Some(_) => {
                        return Err(format!(
                            "declare {} sets a component after an unset one",
                            node.id
                        ));
                    }
                    None => gap = true,
                }
            }
            format!("g.vec({}, [{}])", self.type_expr(ty), parts.join(", "))
        };
        self.bind(i, depth, &expr, "value")
    }

    fn call(&mut self, i: usize, depth: usize) -> Result<(), String> {
        let node = self.nodes[i].clone();
        let group = node
            .group
            .as_ref()
            .ok_or_else(|| format!("call {} names no group", node.id))?;
        let callee = self.callee(&group.definition_ref)?;
        let Some(definition) = (self.shared.lookup)(&group.definition_ref) else {
            return Err(format!("no definition for {}", group.definition_ref));
        };
        let mut feeds = Vec::new();
        for edge in self.incoming[i].clone() {
            let key = self.key_of(&definition.inputs, &edge.target_handle)?;
            let value = self.edge_expr(edge)?;
            feeds.push(format!("{}: {value}", prop(&key)));
        }
        for (handle, value) in node.data.values.clone() {
            let key = self.key_of(&definition.inputs, &handle)?;
            feeds.push(format!("{}: {}", prop(&key), literal(&value)?));
        }
        let mut options = String::new();
        if let Some(label) = &node.data.label {
            let _ = write!(options, ", {{ label: {} }}", js(label));
        }
        let call = format!("g.call({callee}, {{ {} }}{options})", feeds.join(", "));
        let used: Vec<&'a str> = self.used[i].iter().copied().collect();
        if used.is_empty() {
            self.line(depth, &format!("{call};"));
            return Ok(());
        }
        let keyword = self.keyword(i);
        let mut names = Vec::new();
        for handle in used {
            let key = self.key_of(&definition.outputs, handle)?;
            let name = self.name_of(i, handle, &key);
            names.push((handle, key, name));
        }
        if self.hoisted.contains(&i) {
            let temp = self.shared.alloc("call");
            self.line(depth, &format!("const {temp} = {call};"));
            for (handle, key, name) in &names {
                self.line(depth, &format!("{name} = {temp}[{}];", js(key)));
                self.sockets.insert((i, handle), name.clone());
            }
            return Ok(());
        }
        let pattern: Vec<String> = names
            .iter()
            .map(|(_, key, name)| {
                if key == name {
                    prop(key)
                } else {
                    format!("{}: {name}", prop(key))
                }
            })
            .collect();
        self.line(
            depth,
            &format!("{keyword}{{ {} }} = {call};", pattern.join(", ")),
        );
        for (handle, _, name) in names {
            self.sockets.insert((i, handle), name);
        }
        Ok(())
    }

    /// The variable a called group is bound to, defining it first when it isn't in the library.
    fn callee(&mut self, reference: &str) -> Result<String, String> {
        if let Some(name) = self.shared.callees.get(reference) {
            return Ok(name.clone());
        }
        let stem = reference.split('@').next().unwrap_or(reference).to_owned();
        let name = self.shared.alloc(&stem);
        self.shared
            .callees
            .insert(reference.to_owned(), name.clone());
        if library::entry_for_ref(reference).is_some() {
            self.shared.uses_library = true;
            let line = format!("const {name} = libraryGroup({});\n", js(reference));
            self.shared.preamble.push_str(&line);
            return Ok(name);
        }
        let Some(doc) = (self.shared.lookup)(reference) else {
            return Err(format!("no group \"{reference}\""));
        };
        let meta = GroupMeta {
            id: &stem,
            label: doc.label.as_deref().unwrap_or(&stem),
            category: "custom",
            aliases: &[],
            section: &[],
            search_section: None,
        };
        let text = define(self.shared, &meta, doc, &name, false)?;
        self.shared.preamble.push_str(&text);
        Ok(name)
    }

    fn key_of(&self, handles: &[Handle<HandleType>], id: &str) -> Result<String, String> {
        let handle = handles
            .iter()
            .find(|h| h.id == id)
            .ok_or_else(|| format!("no socket {id} on the group"))?;
        handle
            .key
            .clone()
            .ok_or_else(|| format!("socket \"{}\" has no key", handle.label))
    }

    fn match_node(&mut self, i: usize, depth: usize) -> Result<(), String> {
        let selector = self.incoming[i]
            .iter()
            .find(|e| e.target_handle == MATCH_SELECTOR)
            .copied()
            .ok_or_else(|| "a match has no selector".to_owned())?;
        let selector = self.origin(selector);
        let enum_input = self.enum_input(&selector.source_handle)?;
        let variants = enum_input
            .variants
            .clone()
            .ok_or_else(|| "a match selects by an input that isn't an enum".to_owned())?;
        let mut cases = Vec::new();
        for variant in &variants {
            // A case is a link, or a literal the case stores.
            for value in self.operands_for(i, &case_handle(variant.value))? {
                cases.push(format!("{}: {value}", variant.value));
            }
        }
        for edge in self.incoming[i].clone() {
            let known = variants.iter().any(|v| {
                case_handle(v.value) == edge.target_handle || edge.target_handle == MATCH_SELECTOR
            });
            if !known && edge.target_handle != MATCH_SELECTOR {
                return Err(format!(
                    "a match case {} has no variant",
                    edge.target_handle
                ));
            }
        }
        let selector_name = self.edge_expr(selector)?;
        let mut options = Vec::new();
        if cases.len() < variants.len() {
            options.push("partial: true".to_owned());
        }
        if let Some(ty) = self.nodes[i].data.types.get(CASES_FAMILY).copied() {
            options.push(format!("typed: {}", self.type_expr(ty)));
        }
        if self.nodes[i].data.label.is_some() {
            return Err("a match with a label can't be written yet".to_owned());
        }
        let options = if options.is_empty() {
            String::new()
        } else {
            format!(", {{ {} }}", options.join(", "))
        };
        let expr = format!(
            "g.match({selector_name}, {{ {} }}{options})",
            cases.join(", ")
        );
        self.bind(i, depth, &expr, "match")
    }

    fn width_switch(&mut self, i: usize, depth: usize) -> Result<(), String> {
        let value = self.single_operand(i, WIDTH_SWITCH_VALUE, "a width switch's value")?;
        let mut cases = Vec::new();
        for n in 1..=4 {
            let handle = case_handle(n);
            if self.incoming[i].iter().any(|e| e.target_handle == handle)
                || self.nodes[i].data.values.contains_key(&handle)
            {
                cases.push(self.single_operand(i, &handle, "a case")?);
            } else if !cases.is_empty() {
                return Err("a width switch's cases aren't in order".to_owned());
            }
        }
        let typed = self.nodes[i]
            .data
            .types
            .iter()
            .find(|(k, _)| k.starts_with("case-"))
            .map(|(_, t)| *t);
        let expr = match typed {
            Some(ty) => format!(
                "g.widthSwitchAs({}, {value}, [{}])",
                self.type_expr(ty),
                cases.join(", ")
            ),
            None => format!("g.widthSwitch({value}, [{}])", cases.join(", ")),
        };
        self.bind(i, depth, &expr, "switch")
    }

    fn index_switch(&mut self, i: usize, depth: usize) -> Result<(), String> {
        let index = self.single_operand(i, INDEX_SWITCH_INDEX, "an index switch's index")?;
        let count = self.nodes[i].data.cases.unwrap_or(0);
        let mut cases = Vec::new();
        for n in 0..count as i64 {
            cases.push(self.single_operand(i, &case_handle(n), "a case")?);
        }
        let ty = self.nodes[i]
            .data
            .types
            .get(CASES_FAMILY)
            .copied()
            .ok_or_else(|| "an index switch has no type".to_owned())?;
        let expr = format!(
            "g.indexSwitch({index}, {}, [{}])",
            self.type_expr(ty),
            cases.join(", ")
        );
        self.bind(i, depth, &expr, "switch")
    }

    fn render_texture(&mut self, i: usize, depth: usize) -> Result<(), String> {
        let nodes: &'a [GraphNode] = self.nodes;
        let node = &nodes[i];
        let items: &'a [ZoneItem] = node.data.items.as_deref().unwrap_or(&[]);
        let mut entries = Vec::new();
        for item in items {
            let value = self.single_operand(i, &item.id, "a texture's value")?;
            let mut fields = vec![
                format!("label: {}", js(&item.label)),
                format!("value: {value}"),
            ];
            if let HandleType::Fixed(ty) = item.ty
                && ty != WgslType::Vec4f
            {
                fields.push(format!("type: {}", self.type_expr(ty)));
            }
            if let Some(format) = &item.format
                && format != DEFAULT_RENDER_FORMAT.id()
            {
                fields.push(format!("format: {}", js(format)));
            }
            entries.push(format!("{{ {} }}", fields.join(", ")));
        }
        let mut options = Vec::new();
        for (key, name) in [
            (RENDER_PIXELS, "pixels"),
            (RENDER_SCALE, "scale"),
            (RENDER_LIKE, "like"),
        ] {
            if self.incoming[i].iter().any(|e| e.target_handle == key)
                || self.nodes[i].data.values.contains_key(key)
            {
                let value = self.single_operand(i, key, name)?;
                options.push(format!("{name}: {value}"));
            }
        }
        if node.data.settings.get("mips").map(String::as_str) == Some("on") {
            options.push("mips: true".to_owned());
        }
        let call = format!(
            "g.renderTexture([{}], {{ {} }})",
            entries.join(", "),
            options.join(", ")
        );
        let used: Vec<&'a str> = self.used[i].iter().copied().collect();
        if used.is_empty() {
            self.line(depth, &format!("{call};"));
            return Ok(());
        }
        let mut names = Vec::new();
        for item in items {
            if used.contains(&item.id.as_str()) {
                let name = self.name_of(i, &item.id, &item.label);
                names.push((item, name));
            }
        }
        if self.hoisted.contains(&i) {
            let temp = self.shared.alloc("textures");
            self.line(depth, &format!("const {temp} = {call};"));
            for (item, name) in names {
                self.line(depth, &format!("{name} = {temp}[{}];", js(&item.label)));
                self.sockets.insert((i, &item.id), name);
            }
            return Ok(());
        }
        let pattern: Vec<String> = names
            .iter()
            .map(|(item, name)| {
                if &item.label == name {
                    prop(&item.label)
                } else {
                    format!("{}: {name}", prop(&item.label))
                }
            })
            .collect();
        self.line(
            depth,
            &format!("const {{ {} }} = {call};", pattern.join(", ")),
        );
        for (item, name) in names {
            self.sockets.insert((i, &item.id), name);
        }
        Ok(())
    }

    fn generic(&mut self, i: usize, depth: usize) -> Result<(), String> {
        let node = self.nodes[i].clone();
        let descriptor = registered(&node.node_type)
            .ok_or_else(|| format!("a {} node can't be written yet", node.node_type))?;
        let data: &NodeData = &node.data;
        for (k, present) in extra_fields(data) {
            if present {
                return Err(format!(
                    "a {} node's {k} can't be written yet",
                    node.node_type
                ));
            }
        }
        let mut operands: Vec<(String, bool, Vec<String>)> = Vec::new();
        for input in &descriptor.inputs {
            let values = self.operands_for(i, &input.id)?;
            operands.push((input.id.clone(), input.variadic, values));
        }
        // Edges must be made in the order the inputs take them, or the link ids change.
        let order: Vec<usize> = self.incoming[i]
            .iter()
            .filter_map(|e| {
                descriptor
                    .inputs
                    .iter()
                    .position(|inp| inp.id == e.target_handle)
            })
            .collect();
        let sorted = order.windows(2).all(|w| w[0] <= w[1]);
        let first_absent = operands.iter().position(|(_, _, v)| v.is_empty());
        let positional = sorted
            && first_absent.is_none_or(|a| operands[a..].iter().all(|(_, _, v)| v.is_empty()));
        let mut options = Vec::new();
        if !data.settings.is_empty() {
            let settings: Vec<String> = data
                .settings
                .iter()
                .map(|(k, v)| format!("{}: {}", prop(k), js(v)))
                .collect();
            options.push(format!("settings: {{ {} }}", settings.join(", ")));
        }
        if !data.types.is_empty() {
            let mut types = Vec::new();
            for (family, ty) in &data.types {
                types.push(format!("{}: {}", prop(family), self.type_expr(*ty)));
            }
            options.push(format!("types: {{ {} }}", types.join(", ")));
        }
        if let Some(label) = &data.label {
            options.push(format!("label: {}", js(label)));
        }
        let expr = if positional && options.is_empty() {
            let flat: Vec<String> = operands.iter().flat_map(|(_, _, v)| v.clone()).collect();
            let args = flat.iter().map(|a| format!(", {a}")).collect::<String>();
            format!("g.op({}{args})", js(&node.node_type))
        } else {
            let mut parts = Vec::new();
            if positional {
                let flat: Vec<String> = operands.iter().flat_map(|(_, _, v)| v.clone()).collect();
                if !flat.is_empty() {
                    parts.push(format!("operands: [{}]", flat.join(", ")));
                }
            } else {
                let mut named = Vec::new();
                for (id, _, values) in &operands {
                    if values.is_empty() {
                        continue;
                    }
                    named.push(format!("{}: [{}]", prop(id), values.join(", ")));
                }
                parts.push(format!("inputs: {{ {} }}", named.join(", ")));
            }
            parts.extend(options);
            format!(
                "g.node({}, {{ {} }})",
                js(&node.node_type),
                parts.join(", ")
            )
        };
        self.bind(i, depth, &expr, &node.node_type)
    }

    /// The operands of `node`'s input `handle`: its links' sources, or its stored value.
    fn operands_for(&mut self, node: usize, handle: &str) -> Result<Vec<String>, String> {
        let edges: Vec<&'a GraphEdge> = self.incoming[node]
            .iter()
            .copied()
            .filter(|e| e.target_handle == handle)
            .collect();
        if !edges.is_empty() {
            let mut out = Vec::with_capacity(edges.len());
            for edge in edges {
                out.push(self.edge_expr(edge)?);
            }
            return Ok(out);
        }
        match self.nodes[node].data.values.get(handle).cloned() {
            Some(value) => Ok(vec![literal(&value)?]),
            None => Ok(Vec::new()),
        }
    }

    fn single_operand(&mut self, node: usize, handle: &str, what: &str) -> Result<String, String> {
        let mut values = self.operands_for(node, handle)?;
        if values.len() != 1 {
            return Err(format!(
                "{what} of {} has {} values, not one",
                self.nodes[node].node_type,
                values.len()
            ));
        }
        Ok(values.remove(0))
    }

    fn optional_operand(&mut self, node: usize, handle: &str) -> Result<Option<String>, String> {
        let mut values = self.operands_for(node, handle)?;
        match values.len() {
            0 => Ok(None),
            1 => Ok(values.pop()),
            _ => Err(format!("{handle} takes one value")),
        }
    }

    /// The expression for the source of `edge`: a group input, a socket made
    /// earlier, or the literal a variadic input's Declare would hold.
    fn edge_expr(&mut self, edge: &'a GraphEdge) -> Result<String, String> {
        let source = self.index[edge.source.as_str()];
        match self.kind(source) {
            Ok(Kind::Skip) if self.nodes[source].is(GROUP_INPUT) => self
                .inputs
                .get(edge.source_handle.as_str())
                .cloned()
                .ok_or_else(|| format!("group input {} isn't before its use", edge.source_handle)),
            Ok(Kind::Skip) if self.nodes[source].is(REROUTE) => {
                match self.incoming[source].first().copied() {
                    Some(upstream) => self.edge_expr(upstream),
                    None => match self.nodes[source].data.values.get("in").cloned() {
                        Some(value) => literal(&value),
                        None => Err("a reroute has no source".to_owned()),
                    },
                }
            }
            _ if self.auto[source] => {
                let value = self.declared_value(source)?;
                literal(&value)
            }
            _ => self
                .sockets
                .get(&(source, edge.source_handle.as_str()))
                .cloned()
                .ok_or_else(|| {
                    format!(
                        "the socket {} of {} isn't made before it's used",
                        edge.source_handle, self.nodes[source].node_type
                    )
                }),
        }
    }

    /// The value a variadic input's literal Declare holds: its scalar, or its vector's components.
    fn declared_value(&self, declare: usize) -> Result<InputValue, String> {
        let values = &self.nodes[declare].data.values;
        let mut components = Vec::new();
        for c in ["x", "y", "z", "w"] {
            match values.get(c).and_then(component_scalar) {
                Some(s) => components.push(s),
                None => break,
            }
        }
        if components.len() == 4 && components.windows(2).all(|w| w[0] == w[1]) {
            return Ok(InputValue::Scalar(components[0]));
        }
        let mut vector = crate::types::VectorValue::default();
        for (k, s) in components.iter().enumerate() {
            vector.set(k, *s);
        }
        Ok(InputValue::Vector(vector))
    }

    /// Whether the Declare at `i` is the literal a variadic input of a node
    /// creates: its only link goes to a variadic input of a node made before it.
    fn is_auto_literal(&self, i: usize) -> bool {
        let node = &self.nodes[i];
        if node.node_type != "declare"
            || node.data.label.is_some()
            || !node.data.settings.is_empty()
        {
            return false;
        }
        if node.data.types.len() != 1 || !node.data.types.contains_key("declare") {
            return false;
        }
        if node.data.types.get("declare") != Some(&WgslType::F32) {
            return false;
        }
        let mut consumers = self.doc.edges().iter().filter(|e| e.source == node.id);
        let (Some(edge), None) = (consumers.next(), consumers.next()) else {
            return false;
        };
        let Some(&consumer) = self.index.get(edge.target.as_str()) else {
            return false;
        };
        if consumer >= i {
            return false;
        }
        registered(&self.nodes[consumer].node_type).is_some_and(|d| {
            d.inputs
                .iter()
                .any(|input| input.id == edge.target_handle && input.variadic)
        })
    }

    /// The index of the node a link really comes from.
    fn source_index(&self, edge: &'a GraphEdge) -> usize {
        self.index[self.origin(edge).source.as_str()]
    }

    /// The edge a link really comes from: an unlabelled reroute passes its own source on.
    fn origin(&self, edge: &'a GraphEdge) -> &'a GraphEdge {
        let source = self.index[edge.source.as_str()];
        if self.nodes[source].is(REROUTE)
            && self.nodes[source].data.label.is_none()
            && let Some(upstream) = self.incoming[source].first().copied()
        {
            return self.origin(upstream);
        }
        edge
    }

    fn enum_input(&self, handle: &str) -> Result<&'a Handle<HandleType>, String> {
        self.doc
            .inputs
            .iter()
            .find(|h| h.id == handle)
            .ok_or_else(|| format!("{handle} isn't a group input"))
    }

    fn widget(&mut self, widget: &GroupWidget) -> Result<String, String> {
        let GroupWidget::Color { mode, modes } = widget;
        let mode_key = self.key_of(&self.doc.inputs, mode)?;
        let mut entries = Vec::new();
        for (value, mode) in modes {
            let components: Vec<String> = mode
                .components
                .iter()
                .map(|c| self.key_of(&self.doc.inputs, c).map(|k| js(&k)))
                .collect::<Result<_, _>>()?;
            entries.push(format!(
                "{}: {{ space: {}, components: [{}] }}",
                js(value),
                js(&mode.space),
                components.join(", ")
            ));
        }
        Ok(format!(
            "{{ kind: \"color\", mode: {}, modes: {{ {} }} }}",
            js(&mode_key),
            entries.join(", ")
        ))
    }
}

/// The fields of a node's data a source can't write yet, by name, and whether they're set.
fn extra_fields(data: &NodeData) -> Vec<(&'static str, bool)> {
    vec![
        ("code", data.code.is_some()),
        ("sockets", data.sockets.is_some()),
        ("items", data.items.is_some()),
        ("paired output", data.paired_output.is_some()),
        ("max iterations", data.max_iterations.is_some()),
        ("cases", data.cases.is_some()),
        ("curve", data.curve.is_some()),
        ("ramp", data.ramp.is_some()),
        ("note", data.note.is_some()),
        ("tint", data.tint.is_some()),
        ("hide links", data.hide_links.is_some()),
        ("hide unlinked", data.hide_unlinked.is_some()),
        ("asset", data.asset.is_some()),
        ("playback", data.playback.is_some()),
    ]
}

fn component_scalar(value: &InputValue) -> Option<ScalarValue> {
    match value {
        InputValue::Scalar(s) => Some(*s),
        InputValue::Vector(_) => None,
    }
}

/// A stored value as a TypeScript literal: a number, a boolean, or an array of components.
fn literal(value: &InputValue) -> Result<String, String> {
    match value {
        InputValue::Scalar(scalar) => scalar_literal(*scalar),
        InputValue::Vector(vector) => {
            let mut parts = Vec::new();
            let mut gap = false;
            for k in 0..4 {
                match vector.component(k) {
                    Some(ScalarValue::Num(n)) if !gap => parts.push(number(n)?),
                    Some(ScalarValue::Bool(_)) => {
                        return Err(
                            "a vector component that is a boolean can't be written".to_owned()
                        );
                    }
                    Some(_) => return Err("a vector with a gap can't be written".to_owned()),
                    None => gap = true,
                }
            }
            Ok(format!("[{}]", parts.join(", ")))
        }
    }
}

fn scalar_literal(scalar: ScalarValue) -> Result<String, String> {
    match scalar {
        ScalarValue::Bool(b) => Ok(b.to_string()),
        ScalarValue::Num(n) => number(n),
    }
}

fn number(n: f64) -> Result<String, String> {
    if n.is_finite() {
        Ok(format!("{n}"))
    } else {
        Err(format!("{n} can't be written as a number"))
    }
}

/// A string as a JavaScript string literal.
fn js(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned())
}

fn js_value(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned())
}

/// A property name: bare when it's an identifier, quoted otherwise.
fn prop(name: &str) -> String {
    let identifier = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if identifier && !RESERVED.contains(&name) {
        name.to_owned()
    } else {
        js(name)
    }
}

/// `text` as a camel-cased identifier.
fn camel(text: &str) -> String {
    let mut out = String::new();
    let mut upper = false;
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            if out.is_empty() {
                out.push(c.to_ascii_lowercase());
            } else if upper {
                out.push(c.to_ascii_uppercase());
            } else {
                out.push(c);
            }
            upper = false;
        } else {
            upper = !out.is_empty();
        }
    }
    if out.is_empty() {
        "value".to_owned()
    } else if out.starts_with(|c: char| c.is_ascii_digit()) {
        format!("v{out}")
    } else {
        out
    }
}

/// A WGSL type's name, as `types` spells it.
fn type_name(ty: WgslType) -> String {
    serde_json::to_value(ty)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}
