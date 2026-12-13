//! Node groups described from TypeScript. A `GroupBuilderHandle` is driven
//! call by call (type variables, inputs, outputs, nodes, zones, frames); each call
//! runs on the Rust builder as it comes, and `finish` builds the definition and
//! checks it the way an import does: `parse_groups`, the graph's rules (links,
//! cycles, depth), and the diagnostics of an instance (codegen and naga).
//!
//! Operands cross as JSON: `{"socket": n}` is a socket handle (the handles are
//! small integers the calls return), a number, a boolean, or an array of numbers
//! (a vector). Errors name the call that caused them: a call the builder rejects
//! is reported by `finish`, a malformed call throws at once.

use std::collections::{BTreeMap, HashMap};

use group_builder::{
    EnumRef, ErrorKind, Finished, Frame, GroupBuilder, Input, OpenZone, Operand, Output, Ref,
    RenderItem, RenderOptions, RepeatItem, ResolvedGroup, Size, TypeVar, Variant,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use shader_graph::graph::query_results::{DiagnosticWire, Severity};
use shader_graph::graph::{
    ColorWidgetMode, GraphModel, GraphProject, GroupEntry, GroupWidget, GroupsFile, IdSource,
    Point, parse_groups,
};
use shader_graph::library;
use shader_graph::passes::TextureFormat;
use shader_graph::types::{ColorDisplay, HandleType, InputValue, WgslType};
use shader_graph::zones::ZoneKind;
use wasm_bindgen::prelude::*;

/// One call as the facade made it: its position, method and arguments (JSON).
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct CallRef {
    pub index: usize,
    pub method: String,
    pub args: String,
}

/// A mistake and the call it's in (`None` for the group as a whole).
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct CallError {
    pub call: Option<CallRef>,
    pub message: String,
}

/// Why a group doesn't finish: every mistake, and the warnings found with them.
#[derive(Debug, Serialize)]
pub struct GroupFailure {
    pub errors: Vec<CallError>,
    pub diagnostics: Vec<DiagnosticWire>,
}

/// A finished group: its entry (what an import takes) and its warnings.
#[derive(Debug)]
pub struct Described {
    pub entry: GroupEntry,
    pub diagnostics: Vec<DiagnosticWire>,
}

/// An operand as the facade sends it.
#[derive(Deserialize)]
#[serde(untagged)]
enum OperandWire {
    Socket { socket: u32 },
    Number(f64),
    Bool(bool),
    Vector(Vec<f64>),
}

/// A type: a WGSL type by name, or the type variable with that handle.
#[derive(Deserialize)]
#[serde(untagged)]
enum TypeWire {
    Variable { variable: u32 },
    Fixed(WgslType),
}

/// What every kind of input takes beyond its type.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommonWire {
    label: Option<String>,
    min: Option<f64>,
    max: Option<f64>,
    compiled: Option<bool>,
    display: Option<ColorDisplay>,
    owner: Option<OwnerWire>,
    type_owner: Option<TypeOwnerWire>,
    variants_by: Option<u32>,
}

/// The enum input and variant an input is shown for.
#[derive(Deserialize)]
struct OwnerWire {
    input: u32,
    value: i64,
}

/// The type variable and types an input is shown for.
#[derive(Deserialize)]
struct TypeOwnerWire {
    variable: u32,
    types: Vec<WgslType>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InputWire {
    #[serde(rename = "type")]
    ty: TypeWire,
    default: Option<OperandWire>,
    #[serde(flatten)]
    common: CommonWire,
}

#[derive(Deserialize)]
struct VariantWire {
    value: i64,
    label: String,
    types: Option<Vec<WgslType>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EnumWire {
    initial: i64,
    variants: Vec<VariantWire>,
    #[serde(flatten)]
    common: CommonWire,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToggleWire {
    initial: bool,
    #[serde(flatten)]
    common: CommonWire,
}

#[derive(Deserialize)]
struct OutputWire {
    #[serde(rename = "type")]
    ty: Option<TypeWire>,
    label: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SizeWire {
    Pixels {
        pixels: OperandWire,
    },
    Scale {
        scale: OperandWire,
        like: Option<OperandWire>,
    },
}

#[derive(Deserialize)]
struct ItemWire {
    label: String,
    #[serde(rename = "type")]
    ty: TypeWire,
    initial: OperandWire,
    format: Option<String>,
    size: Option<SizeWire>,
}

#[derive(Deserialize)]
struct FrameWire {
    label: String,
    note: Option<String>,
}

/// A node's settings, types, label and inputs, by name, in the order they're given.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct NodeWire {
    #[serde(default)]
    operands: Vec<OperandWire>,
    #[serde(default)]
    inputs: Vec<(String, Vec<OperandWire>)>,
    #[serde(default)]
    settings: HashMap<String, String>,
    #[serde(default)]
    types: HashMap<String, WgslType>,
    label: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CallTargetWire {
    reference: String,
    inputs: Vec<(String, String)>,
    outputs: Vec<(String, String)>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MatchOptionsWire {
    #[serde(default)]
    partial: bool,
    typed: Option<WgslType>,
}

#[derive(Deserialize)]
struct RenderItemWire {
    label: String,
    value: OperandWire,
    #[serde(rename = "type")]
    ty: Option<WgslType>,
    format: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RenderOptionsWire {
    pixels: Option<OperandWire>,
    scale: Option<OperandWire>,
    like: Option<OperandWire>,
    #[serde(default)]
    mips: bool,
}

/// The metadata a group's menu entry and its widget take.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct MetaWire {
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    section: Vec<String>,
    search_section: Option<String>,
    widget: Option<WidgetWire>,
}

/// A group's widget, its inputs named by key.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum WidgetWire {
    Color {
        mode: String,
        modes: BTreeMap<String, ColorModeWire>,
    },
}

#[derive(Deserialize)]
struct ColorModeWire {
    space: String,
    components: [String; 3],
}

/// A zone between `openZone` and `closeZone`.
struct ZoneState {
    call: usize,
    open: Option<OpenZone>,
    labels: Vec<String>,
    next: Vec<(String, Operand)>,
}

/// The counts taken when a call starts, to find what it added.
struct Mark {
    errors: usize,
    elements: (usize, usize),
}

/// A group being described. Each method is one call, and returns handles the
/// later calls take. Methods return `CallError`s, which name the call.
pub struct Describer {
    id: String,
    label: String,
    category: String,
    meta: MetaWire,
    builder: Option<GroupBuilder<'static>>,
    calls: Vec<CallRef>,
    sockets: Vec<Ref>,
    type_vars: Vec<TypeVar>,
    /// The enum inputs, by the socket handle the call returned for them.
    enums: HashMap<u32, EnumRef>,
    inputs: Vec<String>,
    outputs: Vec<String>,
    zones: Vec<ZoneState>,
    frames: usize,
    /// The call that added each node and link, by its id.
    owners: HashMap<String, usize>,
    /// Mistakes the builder recorded during each call.
    faults: Vec<CallError>,
}

/// The builder's resolver: calls name their groups' handles themselves, so the
/// builder never resolves one.
fn no_groups(id: &str) -> Result<ResolvedGroup, ErrorKind> {
    Err(ErrorKind::NoGroup(id.to_owned()))
}

impl Describer {
    pub fn new(id: &str, label: &str, category: &str, meta_json: &str) -> Result<Self, String> {
        let meta: MetaWire = serde_json::from_str(meta_json)
            .map_err(|e| format!("the group's metadata isn't valid JSON: {e}"))?;
        Ok(Self {
            id: id.to_owned(),
            label: label.to_owned(),
            category: category.to_owned(),
            meta,
            builder: Some(GroupBuilder::new(id, &no_groups)),
            calls: Vec::new(),
            sockets: Vec::new(),
            type_vars: Vec::new(),
            enums: HashMap::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            zones: Vec::new(),
            frames: 0,
            owners: HashMap::new(),
            faults: Vec::new(),
        })
    }

    pub fn type_variable(
        &mut self,
        key: &str,
        name: &str,
        types_json: &str,
    ) -> Result<u32, CallError> {
        let mark = self.start("typeVariable", &format!("{key:?}, {name:?}, {types_json}"))?;
        let types: Vec<WgslType> = self.parse(types_json)?;
        let variable = self.b().type_variable(key, name, &types);
        self.type_vars.push(variable);
        self.end(mark);
        Ok(self.type_vars.len() as u32 - 1)
    }

    pub fn input(&mut self, key: &str, options_json: &str) -> Result<u32, CallError> {
        let mark = self.start("input", &format!("{key:?}, {options_json}"))?;
        let options: InputWire = self.parse(options_json)?;
        let mut input = Input::new(self.handle_type(&options.ty)?);
        if let Some(default) = &options.default {
            input = input.default(self.input_value(default)?);
        }
        input = self.common(input, options.common)?;
        let socket = self.b().input(key, input);
        self.inputs.push(key.to_owned());
        let handle = self.socket(socket);
        self.end(mark);
        Ok(handle)
    }

    /// An enum input: a `u32` choosing among variants. Returns its socket handle.
    pub fn enum_input(&mut self, key: &str, options_json: &str) -> Result<u32, CallError> {
        let mark = self.start("enumInput", &format!("{key:?}, {options_json}"))?;
        let options: EnumWire = self.parse(options_json)?;
        let variants: Vec<Variant> = options
            .variants
            .into_iter()
            .map(|v| {
                let variant = Variant::new(v.value, v.label);
                match v.types {
                    Some(types) => variant.types(&types),
                    None => variant,
                }
            })
            .collect();
        let input = Input::enumeration(variants, options.initial);
        let input = self.common(input, options.common)?;
        let enumeration = self.b().enum_input(key, input);
        let handle = self.socket(enumeration.value());
        self.enums.insert(handle, enumeration);
        self.inputs.push(key.to_owned());
        self.end(mark);
        Ok(handle)
    }

    /// A checkbox: a `bool` input. Returns its socket handle.
    pub fn toggle_input(&mut self, key: &str, options_json: &str) -> Result<u32, CallError> {
        let mark = self.start("toggleInput", &format!("{key:?}, {options_json}"))?;
        let options: ToggleWire = self.parse(options_json)?;
        let input = self.common(Input::toggle(options.initial), options.common)?;
        let enumeration = self.b().enum_input(key, input);
        let handle = self.socket(enumeration.value());
        self.enums.insert(handle, enumeration);
        self.inputs.push(key.to_owned());
        self.end(mark);
        Ok(handle)
    }

    /// Applies what every kind of input takes beyond its type.
    fn common(&self, mut input: Input, common: CommonWire) -> Result<Input, CallError> {
        if let Some(label) = common.label {
            input = input.label(label);
        }
        if let Some(min) = common.min {
            input = input.min(min);
        }
        if let Some(max) = common.max {
            input = input.max(max);
        }
        if common.compiled == Some(true) {
            input = input.compiled();
        }
        if let Some(display) = common.display {
            input = input.display(display);
        }
        if let Some(owner) = common.owner {
            let enumeration = self.enum_of(owner.input)?;
            input = input.owner(enumeration, owner.value);
        }
        if let Some(owner) = common.type_owner {
            let variable = self.variable(owner.variable)?;
            input = input.type_owner(variable, &owner.types);
        }
        if let Some(by) = common.variants_by {
            let variable = self.variable(by)?;
            input = input.variants_by(variable);
        }
        Ok(input)
    }

    pub fn output(
        &mut self,
        key: &str,
        source_json: &str,
        options_json: &str,
    ) -> Result<(), CallError> {
        let mark = self.start("output", &format!("{key:?}, {source_json}, {options_json}"))?;
        let source: OperandWire = self.parse(source_json)?;
        let source = self.operand(&source)?;
        let options: OutputWire = self.parse(options_json)?;
        let mut output = match &options.ty {
            Some(ty) => Output::new(self.handle_type(ty)?),
            None => Output::inferred(),
        };
        if let Some(label) = options.label {
            output = output.label(label);
        }
        self.b().output(key, source, output);
        self.outputs.push(key.to_owned());
        self.end(mark);
        Ok(())
    }

    pub fn op(&mut self, node_type: &str, operands_json: &str) -> Result<u32, CallError> {
        let mark = self.start("op", &format!("{node_type:?}, {operands_json}"))?;
        let operands: Vec<OperandWire> = self.parse(operands_json)?;
        let operands = self.operands(&operands)?;
        let first = self.b().op(node_type, operands).first();
        let handle = self.socket(first);
        self.end(mark);
        Ok(handle)
    }

    /// A node with settings, types, a label and inputs by name, as `node(type, spec)` gives.
    pub fn node(&mut self, node_type: &str, spec_json: &str) -> Result<u32, CallError> {
        let mark = self.start("node", &format!("{node_type:?}, {spec_json}"))?;
        let spec: NodeWire = self.parse(spec_json)?;
        let operands = self.operands(&spec.operands)?;
        let mut builder = self.b().node(node_type).args(operands);
        for (name, values) in &spec.inputs {
            let values = self.operands(values)?;
            builder = builder.input(name, values);
        }
        for (key, value) in &spec.settings {
            builder = builder.setting(key, value);
        }
        for (family, ty) in &spec.types {
            builder = builder.typed(family, *ty);
        }
        if let Some(label) = &spec.label {
            builder = builder.label(label);
        }
        let first = builder.add().first();
        let handle = self.socket(first);
        self.end(mark);
        Ok(handle)
    }

    /// The output `name` of the node `socket` belongs to.
    pub fn out(&mut self, socket: u32, name: &str) -> Result<u32, CallError> {
        let mark = self.start("out", &format!("{socket}, {name:?}"))?;
        let source = self.socket_ref(socket)?;
        let found = self.b().output_of(source, name);
        if found == Ref::INVALID {
            return Err(self.fail(format!("the node has no output \"{name}\"")));
        }
        let handle = self.socket(found);
        self.end(mark);
        Ok(handle)
    }

    pub fn constant(&mut self, ty_json: &str, value_json: &str) -> Result<u32, CallError> {
        let mark = self.start("constant", &format!("{ty_json}, {value_json}"))?;
        let ty: WgslType = self.parse(ty_json)?;
        let value: OperandWire = self.parse(value_json)?;
        let value = self.input_value(&value)?;
        let first = self.b().constant(ty, value).first();
        let handle = self.socket(first);
        self.end(mark);
        Ok(handle)
    }

    pub fn vec(&mut self, ty_json: &str, components_json: &str) -> Result<u32, CallError> {
        let mark = self.start("vec", &format!("{ty_json}, {components_json}"))?;
        let ty: WgslType = self.parse(ty_json)?;
        let components: Vec<OperandWire> = self.parse(components_json)?;
        let components = self.operands(&components)?;
        let first = self.b().vec(ty, components).first();
        let handle = self.socket(first);
        self.end(mark);
        Ok(handle)
    }

    pub fn width_switch(&mut self, value_json: &str, cases_json: &str) -> Result<u32, CallError> {
        let mark = self.start("widthSwitch", &format!("{value_json}, {cases_json}"))?;
        let value: OperandWire = self.parse(value_json)?;
        let value = self.operand(&value)?;
        let cases: Vec<OperandWire> = self.parse(cases_json)?;
        let cases = self.operands(&cases)?;
        let first = self.b().width_switch(value, cases).first();
        let handle = self.socket(first);
        self.end(mark);
        Ok(handle)
    }

    pub fn width_switch_as(
        &mut self,
        ty_json: &str,
        value_json: &str,
        cases_json: &str,
    ) -> Result<u32, CallError> {
        let mark = self.start(
            "widthSwitchAs",
            &format!("{ty_json}, {value_json}, {cases_json}"),
        )?;
        let ty: WgslType = self.parse(ty_json)?;
        let value: OperandWire = self.parse(value_json)?;
        let value = self.operand(&value)?;
        let cases: Vec<OperandWire> = self.parse(cases_json)?;
        let cases = self.operands(&cases)?;
        let first = self.b().width_switch_as(ty, value, cases).first();
        let handle = self.socket(first);
        self.end(mark);
        Ok(handle)
    }

    /// A Match node picking by the enum input `selector`; `cases` are `[variant, operand]` pairs.
    pub fn match_on(
        &mut self,
        selector: u32,
        cases_json: &str,
        options_json: &str,
    ) -> Result<u32, CallError> {
        let mark = self.start(
            "match",
            &format!("{selector}, {cases_json}, {options_json}"),
        )?;
        let enumeration = self.enum_of(selector)?.clone();
        let cases: Vec<(i64, OperandWire)> = self.parse(cases_json)?;
        let options: MatchOptionsWire = self.parse(options_json)?;
        let mut switch = self.b().match_on(&enumeration);
        if options.partial {
            switch = switch.partial();
        }
        if let Some(ty) = options.typed {
            switch = switch.typed(ty);
        }
        for (value, operand) in cases {
            let operand = self.operand(&operand)?;
            switch = switch.case(value, operand);
        }
        let first = switch.add().first();
        let handle = self.socket(first);
        self.end(mark);
        Ok(handle)
    }

    /// An Index Switch of `ty` picking among `cases` by `index`.
    pub fn index_switch(
        &mut self,
        index_json: &str,
        ty_json: &str,
        cases_json: &str,
    ) -> Result<u32, CallError> {
        let mark = self.start(
            "indexSwitch",
            &format!("{index_json}, {ty_json}, {cases_json}"),
        )?;
        let index: OperandWire = self.parse(index_json)?;
        let index = self.operand(&index)?;
        let ty: WgslType = self.parse(ty_json)?;
        let cases: Vec<OperandWire> = self.parse(cases_json)?;
        let mut switch = self.b().index_switch(index, ty);
        for operand in cases {
            let operand = self.operand(&operand)?;
            switch = switch.case(0, operand);
        }
        let first = switch.add().first();
        let handle = self.socket(first);
        self.end(mark);
        Ok(handle)
    }

    /// A labelled reroute: a wireless link.
    pub fn wireless(&mut self, label: &str, source_json: &str) -> Result<u32, CallError> {
        let mark = self.start("wireless", &format!("{label:?}, {source_json}"))?;
        let source: OperandWire = self.parse(source_json)?;
        let source = self.operand(&source)?;
        let first = self.b().wireless(label, source).first();
        let handle = self.socket(first);
        self.end(mark);
        Ok(handle)
    }

    /// A call of a group: `target` names its ref and keys, `feeds` are `[key, [operand]]`.
    /// Returns the handle of each output, in the target's output order.
    pub fn call(
        &mut self,
        target_json: &str,
        feeds_json: &str,
        label: Option<String>,
    ) -> Result<Vec<u32>, CallError> {
        let mark = self.start("call", &format!("{target_json}, {feeds_json}, {label:?}"))?;
        let target: CallTargetWire = self.parse(target_json)?;
        let feeds: Vec<(String, Vec<OperandWire>)> = self.parse(feeds_json)?;
        let resolved = ResolvedGroup {
            reference: target.reference,
            inputs: target.inputs,
            outputs: target.outputs.clone(),
        };
        let mut builder = self.b().call_resolved(resolved);
        for (key, values) in &feeds {
            let values = self.operands(values)?;
            builder = builder.input(key, values);
        }
        if let Some(label) = &label {
            builder = builder.label(label);
        }
        let node = builder.add();
        let mut outs = Vec::with_capacity(target.outputs.len());
        for (key, _) in &target.outputs {
            let out = node.out(key);
            if out == Ref::INVALID {
                return Err(self.fail(format!("the called group has no output \"{key}\"")));
            }
            outs.push(out);
        }
        let handles = outs.into_iter().map(|out| self.socket(out)).collect();
        self.end(mark);
        Ok(handles)
    }

    /// A Render Texture drawing `items`. Returns each item's texture, in order.
    pub fn render_texture(
        &mut self,
        items_json: &str,
        options_json: &str,
    ) -> Result<Vec<u32>, CallError> {
        let mark = self.start("renderTexture", &format!("{items_json}, {options_json}"))?;
        let items: Vec<RenderItemWire> = self.parse(items_json)?;
        let options: RenderOptionsWire = self.parse(options_json)?;
        let mut builder_items = Vec::with_capacity(items.len());
        let mut labels = Vec::with_capacity(items.len());
        for item in items {
            let value = self.operand(&item.value)?;
            let mut render = RenderItem::new(item.label.clone(), value);
            if let Some(ty) = item.ty {
                render = render.ty(ty);
            }
            if let Some(format) = &item.format {
                let format = TextureFormat::from_id(format)
                    .ok_or_else(|| self.fail(format!("\"{format}\" is not a texture format")))?;
                render = render.format(format);
            }
            labels.push(item.label);
            builder_items.push(render);
        }
        let render_options = RenderOptions {
            pixels: options
                .pixels
                .as_ref()
                .map(|o| self.operand(o))
                .transpose()?,
            scale: options
                .scale
                .as_ref()
                .map(|o| self.operand(o))
                .transpose()?,
            like: options.like.as_ref().map(|o| self.operand(o)).transpose()?,
            mips: options.mips,
        };
        let rendered = self.b().render_texture(builder_items, render_options);
        let textures: Vec<Ref> = labels.iter().map(|label| rendered.get(label)).collect();
        let handles = textures.into_iter().map(|t| self.socket(t)).collect();
        self.end(mark);
        Ok(handles)
    }

    /// Opens a zone of `kind` (`repeat`, `passes` or `simulation`). `iterations`
    /// is `null` for a simulation.
    pub fn open_zone(&mut self, kind: &str, iterations_json: &str) -> Result<u32, CallError> {
        let mark = self.start("openZone", &format!("{kind:?}, {iterations_json}"))?;
        let kind = match kind {
            "repeat" => ZoneKind::Repeat,
            "passes" => ZoneKind::Passes,
            "simulation" => ZoneKind::Simulation,
            other => {
                return Err(self.fail(format!(
                    "no zone kind \"{other}\" (repeat, passes or simulation)"
                )));
            }
        };
        let iterations: Option<OperandWire> = self.parse(iterations_json)?;
        let iterations = match &iterations {
            Some(iterations) => Some(self.operand(iterations)?),
            None => None,
        };
        let open = self.b().start_zone(kind, iterations);
        self.zones.push(ZoneState {
            call: self.calls.len() - 1,
            open: Some(open),
            labels: Vec::new(),
            next: Vec::new(),
        });
        self.end(mark);
        Ok(self.zones.len() as u32 - 1)
    }

    /// Adds an item to an open zone. Returns the item's value at the start of an iteration.
    pub fn zone_item(&mut self, zone: u32, item_json: &str) -> Result<u32, CallError> {
        let mark = self.start("zoneItem", &format!("{zone}, {item_json}"))?;
        let item: ItemWire = self.parse(item_json)?;
        self.open(zone)?;
        let ty = self.handle_type(&item.ty)?;
        let initial = self.operand(&item.initial)?;
        let mut repeat = RepeatItem::new(item.label.clone(), ty, initial);
        if let Some(format) = &item.format {
            let format = TextureFormat::from_id(format)
                .ok_or_else(|| self.fail(format!("\"{format}\" is not a texture format")))?;
            repeat = repeat.format(format);
        }
        if let Some(size) = &item.size {
            repeat = repeat.size(self.size(size)?);
        }
        let mut open = self.zones[zone as usize]
            .open
            .take()
            .ok_or_else(|| self.fail("the zone is already closed"))?;
        let value = self.b().zone_item(&mut open, repeat);
        self.zones[zone as usize].open = Some(open);
        self.zones[zone as usize].labels.push(item.label);
        let handle = self.socket(value);
        self.end(mark);
        Ok(handle)
    }

    /// The iteration (or the seconds since the last step) of an open zone.
    pub fn zone_iteration(&mut self, zone: u32) -> Result<u32, CallError> {
        let mark = self.start("zoneIteration", &zone.to_string())?;
        let iteration = self.open(zone)?.iteration();
        let handle = self.socket(iteration);
        self.end(mark);
        Ok(handle)
    }

    /// The value an item of an open zone starts an iteration with.
    pub fn zone_state(&mut self, zone: u32, label: &str) -> Result<u32, CallError> {
        let mark = self.start("zoneState", &format!("{zone}, {label:?}"))?;
        let found = self
            .open(zone)?
            .state(label)
            .ok_or_else(|| self.fail(format!("the zone has no item \"{label}\"")))?;
        let handle = self.socket(found);
        self.end(mark);
        Ok(handle)
    }

    /// Sets an item's value for the next iteration of an open zone.
    pub fn zone_set(
        &mut self,
        zone: u32,
        label: &str,
        operand_json: &str,
    ) -> Result<(), CallError> {
        let mark = self.start("zoneSet", &format!("{zone}, {label:?}, {operand_json}"))?;
        let operand: OperandWire = self.parse(operand_json)?;
        let operand = self.operand(&operand)?;
        self.open(zone)?;
        if !self.zones[zone as usize].labels.iter().any(|l| l == label) {
            return Err(self.fail(format!("the zone has no item \"{label}\"")));
        }
        self.zones[zone as usize]
            .next
            .push((label.to_owned(), operand));
        self.end(mark);
        Ok(())
    }

    /// Closes an open zone. Returns the handle of each item's final value, in item order.
    pub fn close_zone(&mut self, zone: u32) -> Result<Vec<u32>, CallError> {
        let mark = self.start("closeZone", &zone.to_string())?;
        self.open(zone)?;
        let state = &mut self.zones[zone as usize];
        let open = state.open.take().expect("checked by open");
        let next = std::mem::take(&mut state.next);
        let labels = state.labels.clone();
        let finals: Vec<Ref> = {
            let repeated = self.b().close_zone(open, next);
            labels.iter().map(|label| repeated.get(label)).collect()
        };
        let handles = finals.into_iter().map(|r| self.socket(r)).collect();
        self.end(mark);
        Ok(handles)
    }

    pub fn begin_frame(&mut self, frame_json: &str) -> Result<(), CallError> {
        let mark = self.start("beginFrame", frame_json)?;
        let wire: FrameWire = self.parse(frame_json)?;
        let mut frame = Frame::new(wire.label);
        if let Some(note) = wire.note {
            frame = frame.note(note);
        }
        self.b().begin_frame(frame);
        self.frames += 1;
        self.end(mark);
        Ok(())
    }

    pub fn end_frame(&mut self) -> Result<(), CallError> {
        let mark = self.start("endFrame", "")?;
        if self.frames == 0 {
            return Err(self.fail("no frame is open"));
        }
        self.frames -= 1;
        self.b().end_frame();
        self.end(mark);
        Ok(())
    }

    /// Builds the group and checks it as an import would. Errors name the calls
    /// that caused them; warnings come back with the entry.
    pub fn finish(&mut self) -> Result<Described, GroupFailure> {
        let Some(builder) = self.builder.take() else {
            return Err(failure(
                vec![whole_group("the group is already finished")],
                vec![],
            ));
        };
        let mut errors = std::mem::take(&mut self.faults);
        if self.frames > 0 {
            errors.push(whole_group("a frame isn't ended (endFrame)"));
        }
        for zone in self.zones.iter().filter(|z| z.open.is_some()) {
            errors.push(CallError {
                call: self.calls.get(zone.call).cloned(),
                message: "the zone isn't closed (closeZone)".to_owned(),
            });
        }
        let inputs: Vec<&str> = self.inputs.iter().map(String::as_str).collect();
        let outputs: Vec<&str> = self.outputs.iter().map(String::as_str).collect();
        let built = builder.finish(&inputs, &outputs);
        if let Err(kinds) = &built
            && errors.is_empty()
        {
            errors.extend(kinds.iter().map(|k| whole_group(&k.to_string())));
        }
        let Finished {
            document,
            dependencies,
            input_keys,
            ..
        } = match built {
            Ok(finished) if errors.is_empty() => finished,
            _ => return Err(failure(errors, vec![])),
        };
        let widget = match self.widget(&input_keys) {
            Ok(widget) => widget,
            Err(message) => return Err(failure(vec![whole_group(&message)], vec![])),
        };
        let mut definition = document;
        definition.label = Some(self.label.clone());
        definition.locked = true;
        definition.widget = widget.clone();
        let version = library::version_of(
            &serde_json::to_value(&definition)
                .map_err(|e| failure(vec![whole_group(&e.to_string())], vec![]))?,
        );
        let entry = GroupEntry {
            id: library::make_ref(&self.id, &version),
            label: self.label.clone(),
            aliases: self.meta.aliases.clone(),
            category: self.category.clone(),
            section: self.meta.section.clone(),
            search_section: self.meta.search_section.clone(),
            dependencies,
            definition,
            widget,
        };
        let file = GroupsFile {
            groups: vec![entry.clone()],
            assets: Vec::new(),
        };
        let text = serde_json::to_string(&file)
            .map_err(|e| failure(vec![whole_group(&e.to_string())], vec![]))?;
        parse_groups(&text).map_err(|e| failure(vec![whole_group(&e.to_string())], vec![]))?;
        self.check_instance(&entry)
    }

    /// The widget the metadata names, with its inputs' keys as handle ids.
    fn widget(&self, input_keys: &[(String, String)]) -> Result<Option<GroupWidget>, String> {
        let Some(widget) = &self.meta.widget else {
            return Ok(None);
        };
        let handle = |key: &str| -> Result<String, String> {
            input_keys
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, id)| id.clone())
                .ok_or_else(|| format!("its widget names no input \"{key}\""))
        };
        match widget {
            WidgetWire::Color { mode, modes } => {
                let mut resolved = BTreeMap::new();
                for (value, colour) in modes {
                    let [a, b, c] = &colour.components;
                    resolved.insert(
                        value.clone(),
                        ColorWidgetMode {
                            space: colour.space.clone(),
                            components: [handle(a)?, handle(b)?, handle(c)?],
                        },
                    );
                }
                Ok(Some(GroupWidget::Color {
                    mode: handle(mode)?,
                    modes: resolved,
                }))
            }
        }
    }

    /// Imports the group into a project, places an instance, and reads what the
    /// core reports about it: its links, codegen and naga.
    fn check_instance(&self, entry: &GroupEntry) -> Result<Described, GroupFailure> {
        // The definition goes in as it is: an import refuses a standard library id,
        // and the group keeps its ref either way.
        let mut project = GraphProject::default();
        project
            .definitions
            .insert(entry.id.clone(), entry.definition.clone());
        let mut model = GraphModel::with_ids(project, IdSource::sequential());
        let Some(instance) = model.add_group_instance(&entry.id, Point::default()) else {
            return Err(failure(
                vec![whole_group("the group can't be placed in a project")],
                vec![],
            ));
        };
        let mut errors = Vec::new();
        let mut warnings = Vec::new();
        // The instance's own problems (an input it leaves unlinked, say) are its
        // user's to decide, not the group's: only the definition's are reported.
        for found in model
            .diagnostics(&[], None)
            .into_iter()
            .filter(|found| found.node_id.as_deref() != Some(instance.as_str()))
        {
            match found.severity {
                Severity::Error => errors.push(CallError {
                    call: self.owner_of(&found.node_id, &found.edge_id),
                    message: found.message,
                }),
                Severity::Warning => warnings.push(found),
            }
        }
        if !errors.is_empty() {
            return Err(failure(errors, warnings));
        }
        Ok(Described {
            entry: entry.clone(),
            diagnostics: warnings,
        })
    }

    fn owner_of(&self, node: &Option<String>, edge: &Option<String>) -> Option<CallRef> {
        node.as_ref()
            .or(edge.as_ref())
            .and_then(|id| self.owners.get(id))
            .and_then(|&index| self.calls.get(index).cloned())
    }

    // ── Helpers ──────────────────────────────────────────────────────────

    /// The builder, live: `start` has checked it.
    fn b(&self) -> &GroupBuilder<'static> {
        self.builder.as_ref().expect("checked by start")
    }

    /// Records the call and takes the counts that tell what it adds.
    fn start(&mut self, method: &str, args: &str) -> Result<Mark, CallError> {
        let call = CallRef {
            index: self.calls.len(),
            method: method.to_owned(),
            args: args.to_owned(),
        };
        self.calls.push(call);
        let Some(builder) = self.builder.as_ref() else {
            return Err(self.fail("the group is already finished"));
        };
        Ok(Mark {
            errors: builder.error_count(),
            elements: builder.element_counts(),
        })
    }

    /// Attributes what the builder recorded during the call, and the nodes and links it added.
    fn end(&mut self, mark: Mark) {
        let Some(builder) = self.builder.as_ref() else {
            return;
        };
        let index = self.calls.len() - 1;
        for message in builder.errors_since(mark.errors) {
            self.faults.push(CallError {
                call: self.calls.get(index).cloned(),
                message,
            });
        }
        let (nodes, links) = builder.element_ids_since(mark.elements);
        for id in nodes.into_iter().chain(links) {
            self.owners.insert(id, index);
        }
    }

    /// A mistake in the call in progress.
    fn fail(&self, message: impl Into<String>) -> CallError {
        CallError {
            call: self.calls.last().cloned(),
            message: message.into(),
        }
    }

    fn parse<T: DeserializeOwned>(&self, text: &str) -> Result<T, CallError> {
        serde_json::from_str(text)
            .map_err(|e| self.fail(format!("arguments aren't valid JSON: {e}")))
    }

    fn open(&self, zone: u32) -> Result<&OpenZone, CallError> {
        let state = self
            .zones
            .get(zone as usize)
            .ok_or_else(|| self.fail(format!("no zone {zone}")))?;
        state
            .open
            .as_ref()
            .ok_or_else(|| self.fail("the zone is already closed"))
    }

    fn socket(&mut self, socket: Ref) -> u32 {
        self.sockets.push(socket);
        self.sockets.len() as u32 - 1
    }

    fn socket_ref(&self, handle: u32) -> Result<Ref, CallError> {
        self.sockets
            .get(handle as usize)
            .copied()
            .ok_or_else(|| self.fail(format!("no socket {handle}")))
    }

    fn enum_of(&self, handle: u32) -> Result<&EnumRef, CallError> {
        self.enums
            .get(&handle)
            .ok_or_else(|| self.fail(format!("socket {handle} isn't an enum input")))
    }

    fn variable(&self, index: u32) -> Result<&TypeVar, CallError> {
        self.type_vars
            .get(index as usize)
            .ok_or_else(|| self.fail(format!("no type variable {index}")))
    }

    fn operand(&self, wire: &OperandWire) -> Result<Operand, CallError> {
        Ok(match wire {
            OperandWire::Socket { socket } => Operand::Ref(self.socket_ref(*socket)?),
            OperandWire::Number(value) => Operand::from(*value),
            OperandWire::Bool(value) => Operand::from(*value),
            OperandWire::Vector(components) => group_builder::vector(components),
        })
    }

    fn operands(&self, wires: &[OperandWire]) -> Result<Vec<Operand>, CallError> {
        wires.iter().map(|w| self.operand(w)).collect()
    }

    /// A stored value, which can't be a socket.
    fn input_value(&self, wire: &OperandWire) -> Result<InputValue, CallError> {
        Ok(match wire {
            OperandWire::Socket { .. } => {
                return Err(self.fail("a default is a value, not a socket"));
            }
            OperandWire::Number(value) => InputValue::from(*value),
            OperandWire::Bool(value) => InputValue::from(*value),
            OperandWire::Vector(components) => InputValue::vector(components),
        })
    }

    fn handle_type(&self, ty: &TypeWire) -> Result<HandleType, CallError> {
        Ok(match ty {
            TypeWire::Fixed(ty) => HandleType::Fixed(*ty),
            TypeWire::Variable { variable } => HandleType::from(self.variable(*variable)?),
        })
    }

    fn size(&self, size: &SizeWire) -> Result<Size, CallError> {
        Ok(match size {
            SizeWire::Pixels { pixels } => Size::Pixels(self.operand(pixels)?),
            SizeWire::Scale { scale, like } => Size::Scale {
                scale: self.operand(scale)?,
                like: like.as_ref().map(|l| self.operand(l)).transpose()?,
            },
        })
    }
}

fn whole_group(message: &str) -> CallError {
    CallError {
        call: None,
        message: message.to_owned(),
    }
}

fn failure(errors: Vec<CallError>, diagnostics: Vec<DiagnosticWire>) -> GroupFailure {
    GroupFailure {
        errors,
        diagnostics,
    }
}

/// A group being described from JavaScript: calls return handles, `finish` returns
/// `{ entry, diagnostics }` as JSON, or throws the JSON of a `GroupFailure`.
#[wasm_bindgen]
pub struct GroupBuilderHandle {
    describer: Describer,
}

/// A call's error as the JSON of a failure, so the facade can type it.
fn thrown(error: CallError) -> JsError {
    JsError::new(&failure_json(failure(vec![error], vec![])))
}

fn failure_json(failure: GroupFailure) -> String {
    serde_json::to_string(&failure).unwrap_or_else(|e| e.to_string())
}

#[wasm_bindgen]
impl GroupBuilderHandle {
    #[wasm_bindgen(constructor)]
    pub fn new(
        id: &str,
        label: &str,
        category: &str,
        meta_json: &str,
    ) -> Result<GroupBuilderHandle, JsError> {
        Ok(GroupBuilderHandle {
            describer: Describer::new(id, label, category, meta_json)
                .map_err(|e| JsError::new(&e))?,
        })
    }

    #[wasm_bindgen(js_name = typeVariable)]
    pub fn type_variable(
        &mut self,
        key: &str,
        name: &str,
        types_json: &str,
    ) -> Result<u32, JsError> {
        self.describer
            .type_variable(key, name, types_json)
            .map_err(thrown)
    }

    pub fn input(&mut self, key: &str, options_json: &str) -> Result<u32, JsError> {
        self.describer.input(key, options_json).map_err(thrown)
    }

    #[wasm_bindgen(js_name = enumInput)]
    pub fn enum_input(&mut self, key: &str, options_json: &str) -> Result<u32, JsError> {
        self.describer.enum_input(key, options_json).map_err(thrown)
    }

    #[wasm_bindgen(js_name = toggleInput)]
    pub fn toggle_input(&mut self, key: &str, options_json: &str) -> Result<u32, JsError> {
        self.describer
            .toggle_input(key, options_json)
            .map_err(thrown)
    }

    pub fn output(
        &mut self,
        key: &str,
        source_json: &str,
        options_json: &str,
    ) -> Result<(), JsError> {
        self.describer
            .output(key, source_json, options_json)
            .map_err(thrown)
    }

    pub fn op(&mut self, node_type: &str, operands_json: &str) -> Result<u32, JsError> {
        self.describer.op(node_type, operands_json).map_err(thrown)
    }

    pub fn node(&mut self, node_type: &str, spec_json: &str) -> Result<u32, JsError> {
        self.describer.node(node_type, spec_json).map_err(thrown)
    }

    pub fn out(&mut self, socket: u32, name: &str) -> Result<u32, JsError> {
        self.describer.out(socket, name).map_err(thrown)
    }

    pub fn constant(&mut self, ty_json: &str, value_json: &str) -> Result<u32, JsError> {
        self.describer.constant(ty_json, value_json).map_err(thrown)
    }

    pub fn vec(&mut self, ty_json: &str, components_json: &str) -> Result<u32, JsError> {
        self.describer.vec(ty_json, components_json).map_err(thrown)
    }

    #[wasm_bindgen(js_name = widthSwitch)]
    pub fn width_switch(&mut self, value_json: &str, cases_json: &str) -> Result<u32, JsError> {
        self.describer
            .width_switch(value_json, cases_json)
            .map_err(thrown)
    }

    #[wasm_bindgen(js_name = widthSwitchAs)]
    pub fn width_switch_as(
        &mut self,
        ty_json: &str,
        value_json: &str,
        cases_json: &str,
    ) -> Result<u32, JsError> {
        self.describer
            .width_switch_as(ty_json, value_json, cases_json)
            .map_err(thrown)
    }

    #[wasm_bindgen(js_name = match)]
    pub fn match_on(
        &mut self,
        selector: u32,
        cases_json: &str,
        options_json: &str,
    ) -> Result<u32, JsError> {
        self.describer
            .match_on(selector, cases_json, options_json)
            .map_err(thrown)
    }

    #[wasm_bindgen(js_name = indexSwitch)]
    pub fn index_switch(
        &mut self,
        index_json: &str,
        ty_json: &str,
        cases_json: &str,
    ) -> Result<u32, JsError> {
        self.describer
            .index_switch(index_json, ty_json, cases_json)
            .map_err(thrown)
    }

    pub fn wireless(&mut self, label: &str, source_json: &str) -> Result<u32, JsError> {
        self.describer.wireless(label, source_json).map_err(thrown)
    }

    pub fn call(
        &mut self,
        target_json: &str,
        feeds_json: &str,
        label: Option<String>,
    ) -> Result<Vec<u32>, JsError> {
        self.describer
            .call(target_json, feeds_json, label)
            .map_err(thrown)
    }

    #[wasm_bindgen(js_name = renderTexture)]
    pub fn render_texture(
        &mut self,
        items_json: &str,
        options_json: &str,
    ) -> Result<Vec<u32>, JsError> {
        self.describer
            .render_texture(items_json, options_json)
            .map_err(thrown)
    }

    #[wasm_bindgen(js_name = openZone)]
    pub fn open_zone(&mut self, kind: &str, iterations_json: &str) -> Result<u32, JsError> {
        self.describer
            .open_zone(kind, iterations_json)
            .map_err(thrown)
    }

    #[wasm_bindgen(js_name = zoneItem)]
    pub fn zone_item(&mut self, zone: u32, item_json: &str) -> Result<u32, JsError> {
        self.describer.zone_item(zone, item_json).map_err(thrown)
    }

    #[wasm_bindgen(js_name = zoneIteration)]
    pub fn zone_iteration(&mut self, zone: u32) -> Result<u32, JsError> {
        self.describer.zone_iteration(zone).map_err(thrown)
    }

    #[wasm_bindgen(js_name = zoneState)]
    pub fn zone_state(&mut self, zone: u32, label: &str) -> Result<u32, JsError> {
        self.describer.zone_state(zone, label).map_err(thrown)
    }

    #[wasm_bindgen(js_name = zoneSet)]
    pub fn zone_set(&mut self, zone: u32, label: &str, operand_json: &str) -> Result<(), JsError> {
        self.describer
            .zone_set(zone, label, operand_json)
            .map_err(thrown)
    }

    /// The final value handles of the zone's items, in item order.
    #[wasm_bindgen(js_name = closeZone)]
    pub fn close_zone(&mut self, zone: u32) -> Result<Vec<u32>, JsError> {
        self.describer.close_zone(zone).map_err(thrown)
    }

    #[wasm_bindgen(js_name = beginFrame)]
    pub fn begin_frame(&mut self, frame_json: &str) -> Result<(), JsError> {
        self.describer.begin_frame(frame_json).map_err(thrown)
    }

    #[wasm_bindgen(js_name = endFrame)]
    pub fn end_frame(&mut self) -> Result<(), JsError> {
        self.describer.end_frame().map_err(thrown)
    }

    pub fn finish(&mut self) -> Result<String, JsError> {
        match self.describer.finish() {
            Ok(described) => serde_json::to_string(&serde_json::json!({
                "entry": described.entry,
                "diagnostics": described.diagnostics,
            }))
            .map_err(|e| JsError::new(&e.to_string())),
            Err(failure) => Err(JsError::new(&failure_json(failure))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sum of a vector's components, as the facade's example describes it.
    fn component_sum(d: &mut Describer) -> Result<(), CallError> {
        let t = d.type_variable("t", "T", r#"["vec3f","f32"]"#)?;
        let vector = d.input(
            "vector",
            &format!(r#"{{"type":{{"variable":{t}}},"label":"Vector"}}"#),
        )?;
        let dot = d.op("dot", &format!(r#"[{{"socket":{vector}}},1]"#))?;
        let switched = d.width_switch(
            &format!(r#"{{"socket":{vector}}}"#),
            &format!(r#"[{{"socket":{vector}}},{{"socket":{dot}}},{{"socket":{dot}}},{{"socket":{dot}}}]"#),
        )?;
        d.output(
            "sum",
            &format!(r#"{{"socket":{switched}}}"#),
            r#"{"type":"f32","label":"Sum"}"#,
        )
    }

    fn describer(id: &str) -> Describer {
        Describer::new(id, "Test", "vector", "{}").expect("metadata is valid")
    }

    #[test]
    fn component_sum_finishes_with_an_entry_and_no_warnings() {
        let mut d = describer("my-component-sum");
        component_sum(&mut d).expect("the calls are accepted");
        let described = d.finish().expect("the group finishes");
        assert!(described.entry.id.starts_with("my-component-sum@"));
        assert_eq!(described.entry.label, "Test");
        assert!(
            described.diagnostics.is_empty(),
            "{:?}",
            described.diagnostics
        );
    }

    #[test]
    fn a_second_finish_is_an_error() {
        let mut d = describer("twice");
        component_sum(&mut d).expect("the calls are accepted");
        d.finish().expect("the group finishes");
        let failure = d.finish().expect_err("the group is finished");
        assert!(failure.errors[0].message.contains("already finished"));
    }

    #[test]
    fn an_unknown_op_is_reported_at_finish_naming_its_call() {
        let mut d = describer("bad-op");
        let t = d
            .type_variable("t", "T", r#"["f32"]"#)
            .expect("type variable");
        let x = d
            .input("x", &format!(r#"{{"type":{{"variable":{t}}}}}"#))
            .expect("input");
        d.op("no-such-node", &format!(r#"[{{"socket":{x}}}]"#))
            .expect("the call itself is accepted");
        let failure = d.finish().expect_err("the op is unknown");
        let call = failure.errors[0].call.clone().expect("names the call");
        assert_eq!(call.method, "op");
        assert!(failure.errors[0].message.contains("no-such-node"));
    }

    #[test]
    fn a_wrong_socket_type_is_reported_at_the_call_that_links_it() {
        let mut d = describer("wrong-type");
        let v = d.input("v", r#"{"type":"vec3f"}"#).expect("input");
        d.output(
            "o",
            &format!(r#"{{"socket":{v}}}"#),
            r#"{"type":"f32","label":"O"}"#,
        )
        .expect("the call itself is accepted");
        let failure = d.finish().expect_err("vec3f can't reach an f32 output");
        let call = failure.errors[0].call.clone().expect("names the call");
        assert_eq!(call.method, "output");
        assert_eq!(call.index, 1);
    }

    #[test]
    fn an_enum_input_picks_its_case_with_a_match() {
        let mut d = describer("picker");
        let mode = d
            .enum_input(
                "mode",
                r#"{"initial":0,"variants":[{"value":0,"label":"A"},{"value":1,"label":"B"}]}"#,
            )
            .expect("enum input");
        let a = d.constant("\"f32\"", "1").expect("constant");
        let b = d.constant("\"f32\"", "2").expect("constant");
        let picked = d
            .match_on(
                mode,
                &format!(r#"[[0,{{"socket":{a}}}],[1,{{"socket":{b}}}]]"#),
                "{}",
            )
            .expect("match");
        d.output(
            "y",
            &format!(r#"{{"socket":{picked}}}"#),
            r#"{"type":"f32","label":"Y"}"#,
        )
        .expect("output");
        let described = d.finish().expect("the group finishes");
        assert_eq!(
            described.entry.definition.inputs[0].key.as_deref(),
            Some("mode")
        );
    }
}
