//! Writes a group as group text, the language that builds a group back from its
//! source. The nodes come out in the order the builder made them (see
//! `group_order`), so building the text gives the same ids and version.
//!
//! A node read by one other node only is written inline in that node's
//! expression, when building the text makes it at the same point; any other node
//! is a `let`. Constructs the text can't write yet are refused with their name.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use crate::graph::group_order::{Kind, Order};
use crate::graph::group_source::{GroupMeta, Lookup, extra_fields};
use crate::graph::{FrameTint, GROUP_INPUT, GraphDocument, GraphEdge, GraphNode, NODE_GROUP};
use crate::library;
use crate::nodes::registered;
use crate::types::{
    ColorDisplay, GroupHandleDef, HandleType, InputValue, ScalarValue, WgslType, toggle_variants,
};

/// Node types the group text writes as its own syntax, or doesn't write yet.
const REFUSED: &[(&str, &str)] = &[
    ("select", "a select"),
    ("switch", "a switch"),
    ("index-switch", "an index switch"),
    ("width-switch", "a width switch"),
    ("match", "a match"),
    ("custom-wgsl", "a custom WGSL node"),
    ("render-texture", "a render texture"),
    ("frag-output", "a frag output"),
];

/// Precedence of the operator syntax: a child with a lower or equal value is parenthesised.
/// Bitwise and shift operators take parentheses whenever they're nested, as WGSL requires.
const PREC_RELATIONAL: u8 = 3;
const PREC_ADD: u8 = 4;
const PREC_MUL: u8 = 5;
const PREC_PREFIX: u8 = 6;
const PREC_BITWISE: u8 = 9;
/// What a member access (`.x`) reads: only a call, a constructor or a name is left unparenthesised.
const PREC_MEMBER: u8 = 10;
const PREC_ATOM: u8 = 100;

/// A group as group text: the text of each group it calls outside the library comes
/// first, as its own definition. Errors name what the text can't say yet.
pub fn group_as_text<'a>(
    meta: &GroupMeta<'_>,
    doc: &'a GraphDocument,
    lookup: Lookup<'a>,
) -> Result<String, String> {
    let mut context = Context {
        lookup,
        defined: HashSet::new(),
        preamble: String::new(),
    };
    let text = write_group(&mut context, meta, doc)?;
    Ok(context.preamble + &text)
}

struct Context<'a> {
    lookup: Lookup<'a>,
    /// The definition refs already written, or being written.
    defined: HashSet<String>,
    preamble: String,
}

fn write_group<'a>(
    context: &mut Context<'a>,
    meta: &GroupMeta<'_>,
    doc: &'a GraphDocument,
) -> Result<String, String> {
    if doc.widget.is_some() {
        return Err(format!(
            "group {}'s colour widget can't be written yet",
            meta.id
        ));
    }
    let mut printer = Printer::new(context, doc)?;
    printer.analyse()?;
    printer.render(meta)
}

/// What an expression reads: a node's output, a component of a Separate Vector, a
/// group input, or a value.
#[derive(Clone, Debug, PartialEq)]
enum Feed {
    Node { node: usize, handle: String },
    Component { separate: usize, component: char },
    Input(String),
    Literal(InputValue),
}

#[derive(Clone, Debug, PartialEq)]
struct Arg {
    name: Option<String>,
    feed: Feed,
}

/// The syntax of a node: an operator, a call, a constructor, or one of the nodes
/// that are statements of their own.
#[derive(Clone, Debug)]
enum Plan {
    /// `a + b + c`, or `a < b`: operands joined by the operator.
    Infix {
        symbol: &'static str,
        precedence: u8,
        operands: Vec<Feed>,
    },
    /// `-a`, `!a`, `~a`.
    Prefix { symbol: &'static str, operand: Feed },
    /// `name<T>(args, key = value)`: a registry node, a group, or a conversion. Its
    /// outputs are read with `.name` where it has several: `(handle, name)` of each.
    Call {
        name: String,
        type_arg: Option<WgslType>,
        args: Vec<Arg>,
        settings: Vec<(String, String)>,
        outputs: Vec<(String, String)>,
    },
    /// `vec3f(a, b, c)`, or the swizzle `v.xyz` of a vector's components.
    Vector { ty: WgslType, parts: Vec<Feed> },
    /// A Declare with no links: a constant, bound with `let`.
    Constant { ty: WgslType, value: InputValue },
    /// A reroute with a label: a wireless link, bound with `let`.
    Wireless { source: Feed },
    /// A Separate Vector: made by its first swizzle, read by `.x` and the like.
    Separate { base: Feed },
}

impl Plan {
    fn feeds(&self) -> Vec<&Feed> {
        match self {
            Plan::Infix { operands, .. } => operands.iter().collect(),
            Plan::Prefix { operand, .. } => vec![operand],
            Plan::Call { args, .. } => args.iter().map(|a| &a.feed).collect(),
            Plan::Vector { parts, .. } => parts.iter().collect(),
            Plan::Wireless { source } => vec![source],
            Plan::Separate { base } => vec![base],
            Plan::Constant { .. } => Vec::new(),
        }
    }

    fn precedence(&self) -> u8 {
        match self {
            Plan::Infix { precedence, .. } => *precedence,
            Plan::Prefix { .. } => PREC_PREFIX,
            _ => PREC_ATOM,
        }
    }

    /// Whether the node can be written inline: an expression, not a statement.
    fn inlinable(&self) -> bool {
        matches!(
            self,
            Plan::Infix { .. }
                | Plan::Prefix { .. }
                | Plan::Call { .. }
                | Plan::Vector { .. }
                | Plan::Separate { .. }
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Owner {
    Node(usize),
    Output(usize),
}

struct Printer<'a, 'c> {
    context: &'c mut Context<'a>,
    doc: &'a GraphDocument,
    order: Order<'a>,
    /// The key of each group input, by handle id: its name in text.
    keys: HashMap<String, String>,
    plans: Vec<Option<Plan>>,
    /// The feed of each output, by index into `doc.outputs`.
    output_feeds: Vec<Feed>,
    mentions: Vec<usize>,
    owners: Vec<Vec<Owner>>,
    /// The node a node is written inside, when it's written inline.
    owner: Vec<Option<Owner>>,
    inline: Vec<bool>,
    /// The first node of each node's inline expression: the node itself when it has none.
    start: Vec<usize>,
    /// The component each Separate Vector is first read with.
    first_component: HashMap<usize, char>,
    names: HashMap<usize, String>,
    used: HashSet<String>,
}

fn reserved(name: &str) -> bool {
    const WORDS: &[&str] = &[
        "group", "in", "out", "let", "state", "frame", "repeat", "passes", "simulate", "render",
        "match", "type", "delete", "rename", "enum", "as", "true", "false", "wgsl", "compute",
    ];
    WORDS.contains(&name) || WgslType::from_id(name).is_some()
}

/// A text name for a group input key or a binding: the key as the text spells it.
fn ident(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        "value".to_owned()
    } else if trimmed.starts_with(|c: char| c.is_ascii_digit()) {
        format!("v_{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

/// The text of a number: the shortest text that reads back as the same f64.
fn number(n: f64) -> Result<String, String> {
    if !n.is_finite() {
        return Err(format!("{n} can't be written as a number"));
    }
    Ok(format!("{n}"))
}

fn scalar_text(scalar: ScalarValue) -> Result<String, String> {
    match scalar {
        ScalarValue::Bool(b) => Ok(b.to_string()),
        ScalarValue::Num(n) => number(n),
    }
}

/// A stored value as written: a number, or a constructor of its components.
fn value_text(value: &InputValue) -> Result<String, String> {
    match value {
        InputValue::Scalar(scalar) => scalar_text(*scalar),
        InputValue::Vector(vector) => {
            let mut parts = Vec::new();
            for k in 0..4 {
                match vector.component(k) {
                    Some(scalar) => parts.push(scalar_text(scalar)?),
                    None => break,
                }
            }
            let ty = match parts.len() {
                2 => WgslType::Vec2f,
                3 => WgslType::Vec3f,
                4 => WgslType::Vec4f,
                _ => return Err("a vector value needs two to four components".to_owned()),
            };
            Ok(format!("{}({})", ty.id(), parts.join(", ")))
        }
    }
}

fn setting_text(value: &str) -> String {
    if !value.is_empty() && value.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        value.to_owned()
    } else {
        format!("{value:?}")
    }
}

/// A variant's text name: its label in snake case, so `Y Up` is `y_up`.
fn variant_name(label: &str) -> Result<String, String> {
    let name: String = label
        .chars()
        .map(|c| {
            if c == ' ' {
                '_'
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect();
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(format!("the variant \"{label}\" has no name in text"));
    }
    Ok(name)
}

/// The label a text name gets when none is written: `from_min` is `From Min`.
fn default_label(name: &str) -> String {
    name.split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect::<String>(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl<'a, 'c> Printer<'a, 'c> {
    fn new(context: &'c mut Context<'a>, doc: &'a GraphDocument) -> Result<Self, String> {
        let order = Order::new(doc)?;
        let mut keys = HashMap::new();
        for input in &doc.inputs {
            let key = input.key.clone().unwrap_or_else(|| input.id.clone());
            keys.insert(input.id.clone(), key);
        }
        let n = order.nodes.len();
        Ok(Printer {
            context,
            doc,
            order,
            keys,
            plans: vec![None; n],
            output_feeds: Vec::new(),
            mentions: vec![0; n],
            owners: vec![Vec::new(); n],
            owner: vec![None; n],
            inline: vec![false; n],
            start: (0..n).collect(),
            first_component: HashMap::new(),
            names: HashMap::new(),
            used: HashSet::new(),
        })
    }

    /// The text name of a group input, which is its key.
    fn input_name(&self, handle: &str) -> Result<String, String> {
        self.keys
            .get(handle)
            .cloned()
            .ok_or_else(|| format!("no group input {handle}"))
    }

    fn feed_of(&mut self, edge: &'a GraphEdge) -> Feed {
        let origin = self.order.origin(edge);
        let src = self.order.index[origin.source.as_str()];
        let node = &self.order.nodes[src];
        if node.is(GROUP_INPUT) {
            return Feed::Input(origin.source_handle.clone());
        }
        if self.order.auto[src] {
            let value = self
                .order
                .declared_value(src)
                .unwrap_or(InputValue::from(0.0));
            return Feed::Literal(value);
        }
        if node.node_type == SEPARATE {
            let component = origin.source_handle.chars().next().unwrap_or('x');
            return Feed::Component {
                separate: src,
                component,
            };
        }
        Feed::Node {
            node: src,
            handle: origin.source_handle.clone(),
        }
    }

    /// The feeds of one input, in the order its links were made.
    fn feeds_into(&mut self, node: usize, handle: &str) -> Vec<Feed> {
        let edges: Vec<&'a GraphEdge> = self.order.incoming[node]
            .iter()
            .copied()
            .filter(|e| e.target_handle == handle)
            .collect();
        if !edges.is_empty() {
            return edges.into_iter().map(|e| self.feed_of(e)).collect();
        }
        self.order.nodes[node]
            .data
            .values
            .get(handle)
            .cloned()
            .map(Feed::Literal)
            .into_iter()
            .collect()
    }

    fn plan(&mut self, i: usize) -> Result<Option<Plan>, String> {
        let nodes: &'a [GraphNode] = self.order.nodes;
        let node = &nodes[i];
        match self.order.kind(i)? {
            Kind::Skip | Kind::Outputs | Kind::Frame => Ok(None),
            Kind::Zone(_) => {
                Err("a zone (repeat, passes or simulate) can't be written yet".to_owned())
            }
            Kind::Match | Kind::WidthSwitch | Kind::IndexSwitch => {
                Err("a match or switch can't be written yet".to_owned())
            }
            Kind::RenderTexture => Err("a render texture can't be written yet".to_owned()),
            Kind::Wireless => {
                let feeds = self.feeds_into(i, "in");
                let [source] = <[Feed; 1]>::try_from(feeds)
                    .map_err(|_| "a reroute takes one link".to_owned())?;
                Ok(Some(Plan::Wireless { source }))
            }
            Kind::Declare => {
                if self.order.auto[i] {
                    return Ok(None);
                }
                self.declare_plan(i)
            }
            Kind::Call => self.call_plan(i).map(Some),
            Kind::Generic => {
                if node.node_type == SEPARATE {
                    return Ok(self.separate_plan(i));
                }
                if let Some((_, what)) = REFUSED.iter().find(|(t, _)| *t == node.node_type) {
                    return Err(format!("{what} can't be written yet"));
                }
                let extras = extra_fields(&node.data);
                if let Some((field, _)) = extras.iter().find(|(_, present)| *present) {
                    return Err(format!(
                        "a {} node's {field} can't be written yet",
                        node.node_type
                    ));
                }
                self.generic_plan(i).map(Some)
            }
        }
    }

    fn declare_plan(&mut self, i: usize) -> Result<Option<Plan>, String> {
        let nodes: &'a [GraphNode] = self.order.nodes;
        let node = &nodes[i];
        let ty = node
            .data
            .types
            .get("declare")
            .copied()
            .ok_or_else(|| format!("declare {} has no type", node.id))?;
        let components = ty.components();
        let linked = !self.order.incoming[i].is_empty();
        if !linked {
            let mut comps = Vec::new();
            for c in ["x", "y", "z", "w"] {
                match node.data.values.get(c) {
                    Some(InputValue::Scalar(s)) => comps.push(*s),
                    _ => break,
                }
            }
            let value = match comps.as_slice() {
                [first, second, third, fourth]
                    if first == second && second == third && third == fourth =>
                {
                    InputValue::Scalar(*first)
                }
                _ => {
                    let mut vector = crate::types::VectorValue::default();
                    for (k, s) in comps.iter().enumerate() {
                        vector.set(k, *s);
                    }
                    InputValue::Vector(vector)
                }
            };
            return Ok(Some(Plan::Constant { ty, value }));
        }
        let mut parts: Vec<Feed> = Vec::new();
        for c in ["x", "y", "z", "w"].iter().take(components) {
            let mut feeds = self.feeds_into(i, c);
            match feeds.len() {
                1 => parts.push(feeds.remove(0)),
                _ => return Err(format!("declare {} has a component with no value", node.id)),
            }
        }
        if parts.len() > 1 && parts.iter().all(|p| *p == parts[0]) {
            parts.truncate(1);
        }
        Ok(Some(Plan::Vector { ty, parts }))
    }

    fn call_plan(&mut self, i: usize) -> Result<Plan, String> {
        let nodes: &'a [GraphNode] = self.order.nodes;
        let node = &nodes[i];
        let group = node
            .group
            .as_ref()
            .ok_or_else(|| format!("call {} names no group", node.id))?;
        let reference = group.definition_ref.clone();
        let definition = self.definition_of(&reference)?;
        let name = self.callee_name(&reference)?;
        let keys: HashMap<&str, &str> = definition
            .inputs
            .iter()
            .filter_map(|h| Some((h.id.as_str(), h.key.as_deref()?)))
            .collect();
        let mut args = Vec::new();
        for edge in self.order.incoming[i].clone() {
            let key = keys
                .get(edge.target_handle.as_str())
                .ok_or_else(|| format!("no input {} on {name}", edge.target_handle))?;
            let feed = self.feed_of(edge);
            args.push(Arg {
                name: Some((*key).to_owned()),
                feed,
            });
        }
        for (handle, value) in node.data.values.clone() {
            let key = keys
                .get(handle.as_str())
                .ok_or_else(|| format!("no input {handle} on {name}"))?;
            args.push(Arg {
                name: Some((*key).to_owned()),
                feed: Feed::Literal(value),
            });
        }
        let outputs: Vec<(String, String)> = definition
            .outputs
            .iter()
            .map(|h| (h.id.clone(), h.key.clone().unwrap_or_else(|| h.id.clone())))
            .collect();
        Ok(Plan::Call {
            name,
            type_arg: None,
            args,
            settings: Vec::new(),
            outputs,
        })
    }

    /// The definition a group call runs: a library group's or one defined in the context.
    fn definition_of(&mut self, reference: &str) -> Result<&'a GraphDocument, String> {
        if let Some(entry) = library::entry_for_ref(reference) {
            return Ok(&entry.definition);
        }
        (self.context.lookup)(reference).ok_or_else(|| format!("no group \"{reference}\""))
    }

    /// The name a group call is written with, and the group's definition written first
    /// when it isn't in the library.
    fn callee_name(&mut self, reference: &str) -> Result<String, String> {
        let stem = reference.split('@').next().unwrap_or(reference).to_owned();
        if library::entry_for_ref(reference).is_some() {
            return Ok(ident(stem.trim_start_matches("std-")));
        }
        if self.context.defined.insert(reference.to_owned()) {
            let doc = self.definition_of(reference)?;
            let label = doc.label.clone().unwrap_or_else(|| stem.clone());
            let meta = GroupMeta {
                id: &stem,
                label: &label,
                category: "custom",
                aliases: &[],
                section: &[],
                search_section: None,
            };
            let text = write_group(self.context, &meta, doc)?;
            self.context.preamble.push_str(&text);
        }
        Ok(ident(&stem))
    }

    fn generic_plan(&mut self, i: usize) -> Result<Plan, String> {
        let nodes: &'a [GraphNode] = self.order.nodes;
        let node = &nodes[i];
        let ty = node.node_type.as_str();
        let descriptor =
            registered(ty).ok_or_else(|| format!("a {ty} node can't be written yet"))?;
        let mut inputs: Vec<(String, bool, Vec<Feed>)> = Vec::new();
        for input in &descriptor.inputs {
            let feeds = self.feeds_into(i, &input.id);
            inputs.push((input.id.clone(), input.variadic, feeds));
        }
        let feeds_in_order: Vec<Feed> = inputs.iter().flat_map(|(_, _, f)| f.clone()).collect();
        let outputs: Vec<(String, String)> = descriptor
            .outputs
            .iter()
            .map(|o| (o.id.clone(), o.id.clone()))
            .collect();
        let operator = |symbol: &'static str, precedence: u8| Plan::Infix {
            symbol,
            precedence,
            operands: feeds_in_order.clone(),
        };
        let setting = |key: &str| node.data.settings.get(key).map(String::as_str);
        let only_op = node.data.settings.len() == 1 && setting("op").is_some();
        let plain = node.data.settings.is_empty() && node.data.types.is_empty();
        let binary = feeds_in_order.len() == 2;
        {
            match ty {
                "add" | "mul" if plain && feeds_in_order.len() >= 2 => {
                    let (symbol, precedence) = if ty == "add" {
                        ("+", PREC_ADD)
                    } else {
                        ("*", PREC_MUL)
                    };
                    return Ok(operator(symbol, precedence));
                }
                "sub" if plain && binary => return Ok(operator("-", PREC_ADD)),
                "div" if plain && binary => return Ok(operator("/", PREC_MUL)),
                "mod" if plain && binary => return Ok(operator("%", PREC_MUL)),
                "negate" if plain && feeds_in_order.len() == 1 => {
                    return Ok(Plan::Prefix {
                        symbol: "-",
                        operand: feeds_in_order[0].clone(),
                    });
                }
                "not" if plain && feeds_in_order.len() == 1 => {
                    return Ok(Plan::Prefix {
                        symbol: "!",
                        operand: feeds_in_order[0].clone(),
                    });
                }
                "bitwise-not" if plain && feeds_in_order.len() == 1 => {
                    return Ok(Plan::Prefix {
                        symbol: "~",
                        operand: feeds_in_order[0].clone(),
                    });
                }
                "compare" if only_op && binary => {
                    let symbol = match setting("op") {
                        Some("==") => Some("=="),
                        Some("!=") => Some("!="),
                        Some("<") => Some("<"),
                        Some("<=") => Some("<="),
                        Some(">") => Some(">"),
                        Some(">=") => Some(">="),
                        _ => None,
                    };
                    if let Some(symbol) = symbol {
                        return Ok(operator(symbol, PREC_RELATIONAL));
                    }
                }
                "boolean-math" if only_op && binary => match setting("op") {
                    Some("and") => return Ok(operator("&&", 2)),
                    Some("or") => return Ok(operator("||", 1)),
                    _ => {}
                },
                "bitwise" if only_op && binary => {
                    if let Some(op @ ("&" | "|" | "^")) = setting("op") {
                        return Ok(operator(static_op(op), PREC_BITWISE));
                    }
                }
                "bit-shift" if only_op && binary => {
                    if let Some(op @ ("<<" | ">>")) = setting("op") {
                        return Ok(operator(static_op(op), PREC_BITWISE));
                    }
                }
                "to-float" | "to-int" | "to-uint" | "to-bool"
                    if plain && feeds_in_order.len() == 1 =>
                {
                    let name = match ty {
                        "to-float" => "f32",
                        "to-int" => "i32",
                        "to-uint" => "u32",
                        _ => "bool",
                    };
                    return Ok(Plan::Call {
                        name: name.to_owned(),
                        type_arg: None,
                        args: vec![Arg {
                            name: None,
                            feed: feeds_in_order[0].clone(),
                        }],
                        settings: Vec::new(),
                        outputs,
                    });
                }
                _ => {}
            }
        }
        self.call_args(i, &descriptor, inputs, outputs)
    }

    /// A registry node as a call: positional arguments in socket order, then named
    /// ones, with its settings and its type argument.
    fn call_args(
        &mut self,
        i: usize,
        descriptor: &crate::types::NodeDescriptor,
        inputs: Vec<(String, bool, Vec<Feed>)>,
        outputs: Vec<(String, String)>,
    ) -> Result<Plan, String> {
        let nodes: &'a [GraphNode] = self.order.nodes;
        let node = &nodes[i];
        let mut args = Vec::new();
        let mut positional = true;
        for (id, variadic, feeds) in inputs {
            if feeds.is_empty() {
                positional = false;
                continue;
            }
            if variadic {
                if !positional {
                    return Err(format!(
                        "{}'s {id} is linked out of order",
                        descriptor.type_id
                    ));
                }
                args.extend(feeds.into_iter().map(|feed| Arg { name: None, feed }));
                continue;
            }
            if feeds.len() != 1 {
                return Err(format!("{}'s {id} takes one link", descriptor.type_id));
            }
            let feed = feeds
                .into_iter()
                .next()
                .unwrap_or(Feed::Literal(InputValue::from(0.0)));
            if positional {
                args.push(Arg { name: None, feed });
            } else {
                args.push(Arg {
                    name: Some(id),
                    feed,
                });
            }
        }
        let mut type_arg = None;
        for (family, ty) in &node.data.types {
            match &descriptor.type_family {
                Some(f) if f.key == *family => type_arg = Some(*ty),
                _ => {
                    return Err(format!(
                        "{}'s {family} type can't be written yet",
                        descriptor.type_id
                    ));
                }
            }
        }
        let settings: Vec<(String, String)> = node
            .data
            .settings
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        Ok(Plan::Call {
            name: ident(&descriptor.type_id),
            type_arg,
            args,
            settings,
            outputs,
        })
    }

    /// Plans every node, then decides which are written inline.
    fn analyse(&mut self) -> Result<(), String> {
        let n = self.order.nodes.len();
        for i in 0..n {
            self.plans[i] = self.plan(i)?;
        }
        for (oi, output) in self.doc.outputs.iter().enumerate() {
            let home = self.order.home_of(oi)?;
            let feed = match self.order.incoming[home]
                .iter()
                .copied()
                .find(|e| e.target_handle == output.id)
            {
                Some(edge) => self.feed_of(edge),
                None => self.order.nodes[home]
                    .data
                    .values
                    .get(&output.id)
                    .cloned()
                    .map(Feed::Literal)
                    .ok_or_else(|| format!("output \"{}\" has no source", output.id))?,
            };
            self.output_feeds.push(feed);
        }
        self.count_mentions();
        self.decide_inline()?;
        Ok(())
    }

    /// A Separate Vector's plan: the base of its swizzles. A Separate Vector is never a
    /// node of its own in the text, so this only records the plan.
    fn separate_plan(&mut self, i: usize) -> Option<Plan> {
        if self.order.nodes[i].node_type != SEPARATE {
            return None;
        }
        let input = registered(SEPARATE)?.inputs.first()?.id.clone();
        let base = self.feeds_into(i, &input).into_iter().next()?;
        Some(Plan::Separate { base })
    }

    fn count_mentions(&mut self) {
        let n = self.order.nodes.len();
        let mut mentions = vec![0usize; n];
        let mut owners: Vec<Vec<Owner>> = vec![Vec::new(); n];
        let note =
            |feed: &Feed, owner: Owner, mentions: &mut Vec<usize>, owners: &mut Vec<Vec<Owner>>| {
                let source = match feed {
                    Feed::Node { node, .. } => Some(*node),
                    Feed::Component { separate, .. } => Some(*separate),
                    _ => None,
                };
                if let Some(source) = source {
                    mentions[source] += 1;
                    if !owners[source].contains(&owner) {
                        owners[source].push(owner);
                    }
                }
            };
        for i in 0..n {
            let Some(plan) = self.plans[i].clone() else {
                continue;
            };
            for feed in plan.feeds() {
                note(feed, Owner::Node(i), &mut mentions, &mut owners);
                if let Feed::Component {
                    separate,
                    component,
                } = feed
                {
                    self.first_component.entry(*separate).or_insert(*component);
                }
            }
        }
        for (oi, feed) in self.output_feeds.clone().iter().enumerate() {
            note(feed, Owner::Output(oi), &mut mentions, &mut owners);
        }
        self.mentions = mentions;
        self.owners = owners;
    }

    /// Chooses the inline nodes. A node is inline when it has one owner that reads
    /// it once (a Separate Vector may have several, and the first is its owner), and
    /// building the owner's expression makes it at the point the builder did. That
    /// holds when the inline operands of the owner are made back to back just before
    /// it, and no statement comes between them.
    fn decide_inline(&mut self) -> Result<(), String> {
        let n = self.order.nodes.len();
        let mut candidate = vec![false; n];
        for k in 0..n {
            let Some(plan) = self.plans[k].clone() else {
                continue;
            };
            if !plan.inlinable()
                || self.order.nodes[k].data.label.is_some() && plan_is_not_separate(&plan)
            {
                continue;
            }
            let owners = self.owners[k].clone();
            let owner = match owners.as_slice() {
                [] => continue,
                [only] if matches!(plan, Plan::Separate { .. }) || self.mentions[k] == 1 => *only,
                many if matches!(plan, Plan::Separate { .. }) => {
                    match many.iter().find(|o| matches!(o, Owner::Node(_))) {
                        Some(first) if many.iter().all(|o| matches!(o, Owner::Node(_))) => *first,
                        _ => continue,
                    }
                }
                _ => continue,
            };
            if let Owner::Node(j) = owner
                && self.order.frame_of[k] != self.order.frame_of[j]
            {
                continue;
            }
            candidate[k] = true;
            self.owner[k] = Some(owner);
        }
        // A Separate Vector read more than once keeps its base as a name.
        for k in 0..n {
            if let Some(Plan::Separate {
                base: Feed::Node { node, .. },
            }) = &self.plans[k]
                && self.mentions[k] > 1
            {
                candidate[*node] = false;
            }
        }
        for j in 0..n {
            let Some(plan) = self.plans[j].clone() else {
                continue;
            };
            let sources: Vec<usize> = plan
                .feeds()
                .into_iter()
                .filter_map(|f| match f {
                    Feed::Node { node, .. } => Some(*node),
                    Feed::Component { separate, .. } => Some(*separate),
                    _ => None,
                })
                .collect();
            let mut accepted = Vec::new();
            let mut roots = Vec::new();
            let mut first = None;
            let mut expect: Option<usize> = None;
            let mut contiguous = true;
            for &k in &sources {
                if candidate[k] && self.owner[k] == Some(Owner::Node(j)) {
                    let lo = self.start[k];
                    match expect {
                        None => first = Some(lo),
                        Some(e) if e != lo => contiguous = false,
                        Some(_) => {}
                    }
                    expect = Some(self.next_opaque(k));
                    accepted.push(k);
                } else {
                    roots.push(k);
                }
            }
            if accepted.is_empty() {
                continue;
            }
            let lo = first.unwrap_or(j);
            let fits = contiguous && expect == Some(j) && roots.iter().all(|&r| r < lo);
            if fits {
                for k in accepted {
                    self.inline[k] = true;
                }
                self.start[j] = lo;
            }
        }
        // Outputs: an inline source ends just before its output's position.
        for (oi, feed) in self.output_feeds.clone().iter().enumerate() {
            let source = match feed {
                Feed::Node { node, .. } => *node,
                Feed::Component { separate, .. } => *separate,
                _ => continue,
            };
            if !candidate[source] || self.owner[source] != Some(Owner::Output(oi)) {
                continue;
            }
            let position = self.output_position(oi)?;
            let home = self.order.home_of(oi)?;
            let same_frame = self.order.frame_of[source] == self.order.frame_of[home];
            if source == position || (self.next_opaque(source) == position && same_frame) {
                self.inline[source] = true;
            }
        }
        Ok(())
    }

    /// Whether node `i` is made by what's built around it rather than by a statement:
    /// a Group Input (made at the first link from it) or an auto literal (made by the
    /// node it feeds). They don't break the run of nodes an expression makes.
    fn transparent(&self, i: usize) -> bool {
        self.order.nodes[i].is(GROUP_INPUT) || self.order.auto[i]
    }

    /// The first node after `k` that is not transparent.
    fn next_opaque(&self, k: usize) -> usize {
        let mut next = k + 1;
        while next < self.order.nodes.len() && self.transparent(next) {
            next += 1;
        }
        next
    }

    /// The node after which output `oi` is written: where the builder made it.
    fn output_position(&self, oi: usize) -> Result<usize, String> {
        self.order
            .pending
            .iter()
            .find(|(_, o)| *o == oi)
            .map(|(p, _)| *p)
            .ok_or_else(|| format!("output {oi} isn't in the order"))
    }
}

fn plan_is_not_separate(plan: &Plan) -> bool {
    !matches!(plan, Plan::Separate { .. })
}

fn static_op(op: &str) -> &'static str {
    match op {
        "&" => "&",
        "|" => "|",
        "^" => "^",
        "<<" => "<<",
        _ => ">>",
    }
}

const SEPARATE: &str = "separate-vector";

impl<'a, 'c> Printer<'a, 'c> {
    fn render(&mut self, meta: &GroupMeta<'_>) -> Result<String, String> {
        let nodes_len = self.order.nodes.len();
        for input in &self.doc.inputs {
            let key = self.input_name(&input.id)?;
            self.used.insert(key);
        }
        for k in 0..nodes_len {
            if self.plans[k].is_some() && !self.inline[k] {
                let base = self.base_name(k)?;
                let name = self.alloc(&base);
                self.names.insert(k, name);
            }
        }
        // A node that only feeds one output is named after it, when it has no label of its own.
        for k in 0..nodes_len {
            let Some(name) = self.names.get(&k).cloned() else {
                continue;
            };
            let [Owner::Output(oi)] = self.owners[k].as_slice() else {
                continue;
            };
            if self.order.nodes[k].data.label.is_some() {
                continue;
            }
            let key = self.doc.outputs[*oi]
                .key
                .clone()
                .unwrap_or_else(|| self.doc.outputs[*oi].id.clone());
            if key != name {
                self.used.remove(&name);
                let named = self.alloc(&key);
                self.names.insert(k, named);
            }
        }
        let mut out = String::new();
        out.push_str(&header(meta)?);
        for variable in &self.doc.type_variables {
            let key = variable.key.clone().unwrap_or_default();
            if key != variable.name.to_lowercase() {
                return Err(format!(
                    "type variable {} is keyed {key}; text names it by its name in lower case",
                    variable.name
                ));
            }
            let types: Vec<&str> = variable.types.iter().map(|t| t.id()).collect();
            let _ = writeln!(out, "  type {} = {}", variable.name, types.join(" | "));
        }
        for input in &self.doc.inputs {
            let line = self.input_line(input)?;
            let _ = writeln!(out, "  {line}");
        }
        self.walk(&mut out, 0, nodes_len, 1)?;
        out.push_str("}\n");
        Ok(out)
    }

    fn alloc(&mut self, base: &str) -> String {
        let stem = if base.is_empty() {
            "value".to_owned()
        } else {
            base.to_owned()
        };
        let mut name = stem.clone();
        let mut n = 2;
        while self.used.contains(&name) || reserved(&name) {
            name = format!("{stem}{n}");
            n += 1;
        }
        self.used.insert(name.clone());
        name
    }

    /// The name a node's `let` is given: its label, or the registry type it is.
    fn base_name(&self, k: usize) -> Result<String, String> {
        let node = &self.order.nodes[k];
        if let Some(label) = node.data.label.as_deref() {
            return Ok(ident(label));
        }
        Ok(match self.plans[k].as_ref() {
            Some(Plan::Separate { .. }) => "component".to_owned(),
            Some(Plan::Constant { .. } | Plan::Vector { .. }) => "value".to_owned(),
            _ if node.is(NODE_GROUP) => {
                let reference = node
                    .group
                    .as_ref()
                    .map(|g| g.definition_ref.clone())
                    .unwrap_or_default();
                let stem = reference.split('@').next().unwrap_or_default();
                ident(stem.trim_start_matches("std-"))
            }
            _ => ident(&node.node_type),
        })
    }

    fn input_line(&self, input: &GroupHandleDef) -> Result<String, String> {
        let key = self.input_name(&input.id)?;
        check_text_name(&key)?;
        let mut attrs = Vec::new();
        if let Some(min) = input.min {
            attrs.push(format!("@min({})", number(min)?));
        }
        if let Some(max) = input.max {
            attrs.push(format!("@max({})", number(max)?));
        }
        if input.compiled == Some(true) {
            attrs.push("@compiled".to_owned());
        }
        match input.display {
            Some(ColorDisplay::Swatch) => attrs.push("@display(swatch)".to_owned()),
            Some(ColorDisplay::Wheel) => attrs.push("@display(wheel)".to_owned()),
            None => {}
        }
        if let Some(owner) = &input.owner {
            let enum_input = self
                .doc
                .inputs
                .iter()
                .find(|h| h.id == owner.enum_id)
                .ok_or_else(|| format!("{key} is shown by an input that isn't in the group"))?;
            let enum_key = self.input_name(&enum_input.id)?;
            let variant = enum_input
                .variants
                .as_ref()
                .and_then(|vs| vs.iter().find(|v| v.value == owner.value))
                .ok_or_else(|| format!("{key} is shown by a value its input doesn't have"))?;
            attrs.push(format!(
                "@show_if({enum_key} == {})",
                variant_name(&variant.label)?
            ));
        }
        if let Some(owner) = &input.type_owner {
            let variable = self
                .doc
                .type_variables
                .iter()
                .find(|v| v.id == owner.variable)
                .ok_or_else(|| {
                    format!("{key} is shown by a type variable that isn't in the group")
                })?;
            let types: Vec<&str> = owner.types.iter().map(|t| t.id()).collect();
            attrs.push(format!(
                "@show_if({}: {})",
                variable.name,
                types.join(" | ")
            ));
        }
        let mut line = String::new();
        for attr in &attrs {
            line.push_str(attr);
            line.push(' ');
        }
        let default = self.doc.defaults.get(&input.id);
        let label = if input.label != key {
            format!(" {:?}", input.label)
        } else {
            String::new()
        };
        match (&input.variants, &input.ty) {
            (Some(variants), _) if *variants == toggle_variants() => {
                let initial = match default.map(|d| d.component(0)) {
                    Some(v) => v != 0.0,
                    None => false,
                };
                let _ = write!(line, "in {key}: bool{label} = {initial}");
            }
            (Some(variants), _) => {
                let mut items = Vec::new();
                let mut expected = 0;
                for variant in variants {
                    let mut item = variant_name(&variant.label)?;
                    if let Some(types) = &variant.types {
                        let names: Vec<&str> = types.iter().map(|t| t.id()).collect();
                        let _ = write!(item, "({})", names.join(" | "));
                    }
                    if variant.value != expected {
                        let _ = write!(item, " = {}", variant.value);
                    }
                    if default_label(&variant_name(&variant.label)?) != variant.label {
                        let _ = write!(item, " {:?}", variant.label);
                    }
                    items.push(item);
                    expected = variant.value + 1;
                }
                let param = match &input.variants_by {
                    Some(var) => {
                        let name = self
                            .doc
                            .type_variables
                            .iter()
                            .find(|v| v.id == *var)
                            .map(|v| v.name.clone())
                            .ok_or_else(|| {
                                format!(
                                    "{key} is enum over a type variable that isn't in the group"
                                )
                            })?;
                        format!("({name})")
                    }
                    None => String::new(),
                };
                let first = variants.first().map(|v| v.value);
                let initial = match default {
                    Some(value) => {
                        let value = value.component(0) as i64;
                        match variants.iter().find(|v| v.value == value) {
                            Some(v) if Some(value) != first => {
                                format!(" = {}", variant_name(&v.label)?)
                            }
                            Some(_) => String::new(),
                            None => format!(" = {value}"),
                        }
                    }
                    None => String::new(),
                };
                let _ = write!(
                    line,
                    "in {key}: enum{param} {{ {} }}{label}{initial}",
                    items.join(", ")
                );
            }
            (None, HandleType::Fixed(WgslType::Bool)) => {
                return Err(format!(
                    "input {key} is a plain bool; the text writes bools as toggles, and plain bools are waiting on a decision"
                ));
            }
            (None, HandleType::Fixed(ty)) => {
                let default_text = match default {
                    Some(value) => format!(" = {}", value_text(value)?),
                    None => String::new(),
                };
                let _ = write!(line, "in {key}: {}{label}{default_text}", ty.id());
            }
            (None, HandleType::Variable { variable }) => {
                let name = self
                    .doc
                    .type_variables
                    .iter()
                    .find(|v| v.id == *variable)
                    .map(|v| v.name.clone())
                    .ok_or_else(|| {
                        format!("{key} is typed by a type variable that isn't in the group")
                    })?;
                let default_text = match default {
                    Some(value) => format!(" = {}", value_text(value)?),
                    None => String::new(),
                };
                let _ = write!(line, "in {key}: {name}{label}{default_text}");
            }
            (None, HandleType::Inferred) => return Err(format!("input {key} has no type")),
        }
        Ok(line)
    }

    /// The statements of the nodes in `from..to`, at `depth`, each followed by the outputs
    /// the builder made right after it. A frame's outputs are written inside it.
    fn walk(&self, out: &mut String, from: usize, to: usize, depth: usize) -> Result<(), String> {
        let mut i = from;
        while i < to {
            if self.order.kind(i)? == Kind::Frame {
                let end = self.order.frame_end(i, to);
                self.frame_header(out, i, depth)?;
                self.walk(out, i + 1, end, depth + 1)?;
                indent(out, depth);
                out.push_str("}\n");
                i = end;
            } else {
                self.statement(out, i, depth)?;
                self.outputs(out, i, i + 1, depth)?;
                i += 1;
            }
        }
        Ok(())
    }

    fn frame_header(&self, out: &mut String, f: usize, depth: usize) -> Result<(), String> {
        let node = &self.order.nodes[f];
        let label = node
            .data
            .label
            .clone()
            .ok_or_else(|| format!("frame {} has no label", node.id))?;
        indent(out, depth);
        if let Some(tint) = node.data.tint {
            let _ = write!(out, "@tint({}) ", tint_name(tint));
        }
        let _ = write!(out, "frame {label:?}");
        if let Some(note) = &node.data.note {
            let _ = write!(out, " {note:?}");
        }
        out.push_str(" {\n");
        Ok(())
    }

    fn outputs(
        &self,
        out: &mut String,
        from: usize,
        to: usize,
        depth: usize,
    ) -> Result<(), String> {
        for &(position, oi) in &self.order.pending {
            if position < from || position >= to {
                continue;
            }
            let output = &self.doc.outputs[oi];
            let key = output.key.clone().unwrap_or_else(|| output.id.clone());
            check_text_name(&key)?;
            let ty = match &output.ty {
                HandleType::Fixed(ty) => format!(": {}", ty.id()),
                HandleType::Variable { variable } => {
                    let name = self
                        .doc
                        .type_variables
                        .iter()
                        .find(|v| v.id == *variable)
                        .map(|v| v.name.clone())
                        .ok_or_else(|| {
                            format!(
                                "output {key} is typed by a type variable that isn't in the group"
                            )
                        })?;
                    format!(": {name}")
                }
                HandleType::Inferred => String::new(),
            };
            let label = if output.label != key {
                format!(" {:?}", output.label)
            } else {
                String::new()
            };
            let source = self.feed_text(&self.output_feeds[oi], None)?;
            indent(out, depth);
            let _ = writeln!(out, "out {key}{ty}{label} = {source}");
        }
        Ok(())
    }

    /// A node's statement, when it's one: a `let`, with the label or wireless attribute
    /// it has. Inline nodes and skipped kinds have none.
    fn statement(&self, out: &mut String, k: usize, depth: usize) -> Result<(), String> {
        let Some(plan) = self.plans[k].as_ref() else {
            return Ok(());
        };
        if self.inline[k] {
            return Ok(());
        }
        let name = self
            .names
            .get(&k)
            .cloned()
            .ok_or_else(|| format!("node {k} has no name"))?;
        let node = &self.order.nodes[k];
        let attr = match (plan, node.data.label.as_deref()) {
            (Plan::Wireless { .. }, Some(label)) => {
                if default_label(&name) == label {
                    "@wireless ".to_owned()
                } else {
                    format!("@wireless({label:?}) ")
                }
            }
            (_, Some(label)) => format!("@label({label:?}) "),
            _ => String::new(),
        };
        let rhs = match plan {
            Plan::Separate { base } => {
                let component = self.first_component.get(&k).copied().unwrap_or('x');
                format!("{}.{component}", self.feed_text(base, Some(PREC_MEMBER))?)
            }
            Plan::Wireless { source } => self.feed_text(source, None)?,
            Plan::Constant { ty, value } => constant_text(*ty, value)?,
            other => self.plan_text(other)?,
        };
        indent(out, depth);
        let _ = writeln!(out, "{attr}let {name} = {rhs}");
        Ok(())
    }

    fn plan_text(&self, plan: &Plan) -> Result<String, String> {
        match plan {
            Plan::Infix {
                symbol,
                precedence,
                operands,
            } => {
                let mut parts = Vec::new();
                for operand in operands {
                    parts.push(self.feed_text(operand, Some(*precedence))?);
                }
                Ok(parts.join(&format!(" {symbol} ")))
            }
            Plan::Prefix { symbol, operand } => {
                let text = self.feed_text(operand, Some(PREC_PREFIX))?;
                let gap = if text.starts_with('-') { " " } else { "" };
                Ok(format!("{symbol}{gap}{text}"))
            }
            Plan::Call {
                name,
                type_arg,
                args,
                settings,
                ..
            } => {
                let mut items = Vec::new();
                for arg in args {
                    let value = self.feed_text(&arg.feed, None)?;
                    items.push(match &arg.name {
                        Some(name) => format!("{name} = {value}"),
                        None => value,
                    });
                }
                for (key, value) in settings {
                    items.push(format!("{key} = {}", setting_text(value)));
                }
                let targ = match type_arg {
                    Some(ty) => format!("<{}>", ty.id()),
                    None => String::new(),
                };
                Ok(format!("{name}{targ}({})", items.join(", ")))
            }
            Plan::Vector { ty, parts } => self.vector_text(*ty, parts),
            Plan::Constant { ty, value } => constant_text(*ty, value),
            Plan::Wireless { .. } | Plan::Separate { .. } => {
                Err("a statement can't be an expression".to_owned())
            }
        }
    }

    /// A constructor, or the swizzle of a whole vector when its parts are one
    /// Separate Vector's components in order.
    fn vector_text(&self, ty: WgslType, parts: &[Feed]) -> Result<String, String> {
        let components = ty.components();
        if parts.len() == 1 {
            return Ok(format!("{}({})", ty.id(), self.feed_text(&parts[0], None)?));
        }
        if let Some(Feed::Component { separate, .. }) = parts.first()
            && self.inline[*separate]
            && parts.len() == components
            && parts.iter().enumerate().all(|(i, p)| matches!(p, Feed::Component { separate: s, component } if s == separate && *component == COMPONENTS[i]))
        {
            let base = self.separate_base(*separate)?;
            return Ok(format!("{}.{}", self.feed_text(&base, Some(PREC_MEMBER))?, COMPONENTS[..components].iter().collect::<String>()));
        }
        let mut items = Vec::new();
        let mut i = 0;
        while i < parts.len() {
            if let Feed::Component { separate, .. } = &parts[i]
                && self.inline[*separate]
            {
                let mut run = String::new();
                let mut j = i;
                while j < parts.len() {
                    match &parts[j] {
                        Feed::Component {
                            separate: s,
                            component,
                        } if s == separate => {
                            run.push(*component);
                            j += 1;
                        }
                        _ => break,
                    }
                }
                let base = self.separate_base(*separate)?;
                items.push(format!(
                    "{}.{run}",
                    self.feed_text(&base, Some(PREC_MEMBER))?
                ));
                i = j;
                continue;
            }
            items.push(self.feed_text(&parts[i], None)?);
            i += 1;
        }
        Ok(format!("{}({})", ty.id(), items.join(", ")))
    }

    fn separate_base(&self, separate: usize) -> Result<Feed, String> {
        match self.plans[separate].as_ref() {
            Some(Plan::Separate { base }) => Ok(base.clone()),
            _ => Err(format!("node {separate} isn't a Separate Vector")),
        }
    }

    /// A feed as an expression. An inline node is written in place; anything else by its name.
    fn feed_text(&self, feed: &Feed, parent: Option<u8>) -> Result<String, String> {
        match feed {
            Feed::Input(handle) => self.input_name(handle),
            Feed::Literal(value) => value_text(value),
            Feed::Node { node, handle } => {
                let plan = self.plans[*node]
                    .as_ref()
                    .ok_or_else(|| format!("node {node} isn't written"))?;
                let member = self.member_of(*node, handle)?;
                if self.inline[*node] {
                    let text = self.plan_text(plan)?;
                    let wrap = parent.is_some_and(|p| plan.precedence() <= p)
                        || (!member.is_empty() && plan.precedence() < PREC_ATOM);
                    Ok(if wrap {
                        format!("({text}){member}")
                    } else {
                        format!("{text}{member}")
                    })
                } else {
                    let name = self
                        .names
                        .get(node)
                        .ok_or_else(|| format!("node {node} has no name"))?;
                    Ok(format!("{name}{member}"))
                }
            }
            Feed::Component {
                separate,
                component,
            } => {
                if !self.inline[*separate] && self.first_component.get(separate) == Some(component)
                {
                    let name = self
                        .names
                        .get(separate)
                        .ok_or_else(|| format!("node {separate} has no name"))?;
                    return Ok(name.clone());
                }
                let base = self.separate_base(*separate)?;
                Ok(format!(
                    "{}.{component}",
                    self.feed_text(&base, Some(PREC_MEMBER))?
                ))
            }
        }
    }

    /// The `.name` that reads one of a node's outputs, where it has several.
    fn member_of(&self, node: usize, handle: &str) -> Result<String, String> {
        let outputs: Vec<(String, String)> = match self.plans[node].as_ref() {
            Some(Plan::Call { outputs, .. }) => outputs.clone(),
            _ => return Ok(String::new()),
        };
        if outputs.len() < 2 {
            return Ok(String::new());
        }
        let (_, name) = outputs
            .iter()
            .find(|(id, _)| id == handle)
            .ok_or_else(|| format!("node {node} has no output {handle}"))?;
        Ok(format!(".{name}"))
    }
}

const COMPONENTS: [char; 4] = ['x', 'y', 'z', 'w'];

fn indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("  ");
    }
}

fn check_text_name(name: &str) -> Result<(), String> {
    if !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !name.starts_with(|c: char| c.is_ascii_digit())
    {
        Ok(())
    } else {
        Err(format!(
            "\"{name}\" isn't a name the group text can write: keys are snake case (lower-case letters, digits and underscores)"
        ))
    }
}

fn tint_name(tint: FrameTint) -> &'static str {
    tint.id()
}

fn constant_text(ty: WgslType, value: &InputValue) -> Result<String, String> {
    match value {
        InputValue::Scalar(scalar) => Ok(format!("{}({})", ty.id(), scalar_text(*scalar)?)),
        InputValue::Vector(vector) => {
            let mut parts = Vec::new();
            for k in 0..4 {
                match vector.component(k) {
                    Some(scalar) => parts.push(scalar_text(scalar)?),
                    None => break,
                }
            }
            Ok(format!("{}({})", ty.id(), parts.join(", ")))
        }
    }
}

/// The header of a group: its attributes, and its `group` line.
fn header(meta: &GroupMeta<'_>) -> Result<String, String> {
    check_text_name(&meta.id.replace('-', "_"))?;
    let mut attrs = Vec::new();
    if !meta.category.is_empty() {
        attrs.push(format!("@category({})", setting_text(meta.category)));
    }
    if !meta.aliases.is_empty() {
        let names: Vec<String> = meta.aliases.iter().map(|a| format!("{a:?}")).collect();
        attrs.push(format!("@aliases({})", names.join(", ")));
    }
    let helper = meta.section.len() > 1
        && meta.section.first().map(String::as_str) == Some("Helpers")
        && meta.search_section == Some("Helpers");
    if helper {
        attrs.push(format!("@helper({:?})", meta.section[1..].join("/")));
    } else {
        if !meta.section.is_empty() {
            attrs.push(format!("@section({:?})", meta.section.join("/")));
        }
        if let Some(search) = meta.search_section {
            attrs.push(format!("@search({search:?})"));
        }
    }
    let default = default_label(&meta.id.trim_start_matches("std-").replace('-', "_"));
    let label = if meta.label != default {
        format!(" {:?}", meta.label)
    } else {
        String::new()
    };
    let mut out = String::new();
    if !attrs.is_empty() {
        out.push_str(&attrs.join(" "));
        out.push('\n');
    }
    let _ = writeln!(out, "group {}{label} {{", meta.id);
    Ok(out)
}
