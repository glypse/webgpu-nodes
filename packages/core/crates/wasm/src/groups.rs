//! Node groups described from TypeScript. A `GroupBuilderHandle` is driven
//! call by call (type variables, inputs, outputs, ops, zones, frames); each call
//! runs on the Rust builder as it comes, and `finish` builds the definition and
//! checks it the way an import does: `parse_groups`, the graph's rules (links,
//! cycles, depth), and the diagnostics of an instance (codegen and naga).
//!
//! Operands cross as JSON: `{"socket": n}` is a socket handle (the handles are
//! small integers the calls return), a number, a boolean, or an array of numbers
//! (a vector). Errors name the call that caused them: a call the builder rejects
//! is reported by `finish`, a malformed call throws at once.

use std::collections::HashMap;

use group_builder::{
    ErrorKind, Finished, Frame, GroupBuilder, Input, OpenZone, Operand, Output, Ref, RepeatItem,
    ResolvedGroup, Size, TypeVar,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use shader_graph::graph::query_results::{DiagnosticWire, Severity};
use shader_graph::graph::{
    GraphModel, GraphProject, GroupEntry, GroupsFile, IdSource, Point, parse_groups,
};
use shader_graph::library;
use shader_graph::types::{HandleType, InputValue, WgslType};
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InputWire {
    #[serde(rename = "type")]
    ty: TypeWire,
    label: Option<String>,
    default: Option<OperandWire>,
    min: Option<f64>,
    max: Option<f64>,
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
    size: Option<SizeWire>,
}

#[derive(Deserialize)]
struct FrameWire {
    label: String,
    note: Option<String>,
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
    builder: Option<GroupBuilder<'static>>,
    calls: Vec<CallRef>,
    sockets: Vec<Ref>,
    type_vars: Vec<TypeVar>,
    inputs: Vec<String>,
    outputs: Vec<String>,
    zones: Vec<ZoneState>,
    frames: usize,
    /// The call that added each node and link, by its id.
    owners: HashMap<String, usize>,
    /// Mistakes the builder recorded during each call.
    faults: Vec<CallError>,
}

/// The builder's resolver: a group can't call other groups yet.
fn no_groups(id: &str) -> Result<ResolvedGroup, ErrorKind> {
    Err(ErrorKind::NoGroup(id.to_owned()))
}

impl Describer {
    pub fn new(id: &str, label: &str, category: &str) -> Self {
        Self {
            id: id.to_owned(),
            label: label.to_owned(),
            category: category.to_owned(),
            builder: Some(GroupBuilder::new(id, &no_groups)),
            calls: Vec::new(),
            sockets: Vec::new(),
            type_vars: Vec::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            zones: Vec::new(),
            frames: 0,
            owners: HashMap::new(),
            faults: Vec::new(),
        }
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
        if let Some(label) = options.label {
            input = input.label(label);
        }
        if let Some(default) = &options.default {
            input = input.default(self.input_value(default)?);
        }
        if let Some(min) = options.min {
            input = input.min(min);
        }
        if let Some(max) = options.max {
            input = input.max(max);
        }
        let socket = self.b().input(key, input);
        self.inputs.push(key.to_owned());
        let handle = self.socket(socket);
        self.end(mark);
        Ok(handle)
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

    /// Opens a zone of `kind` (`repeat`, `passes` or `simulation`). `iterations`
    /// is `null` for a simulation; `items` are the zone's state items.
    pub fn open_zone(
        &mut self,
        kind: &str,
        iterations_json: &str,
        items_json: &str,
    ) -> Result<u32, CallError> {
        let mark = self.start(
            "openZone",
            &format!("{kind:?}, {iterations_json}, {items_json}"),
        )?;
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
        let items: Vec<ItemWire> = self.parse(items_json)?;
        let mut labels = Vec::with_capacity(items.len());
        let mut repeat_items = Vec::with_capacity(items.len());
        for item in &items {
            let ty = self.handle_type(&item.ty)?;
            let initial = self.operand(&item.initial)?;
            let mut repeat = RepeatItem::new(item.label.clone(), ty, initial);
            if let Some(size) = &item.size {
                repeat = repeat.size(self.size(size)?);
            }
            labels.push(item.label.clone());
            repeat_items.push(repeat);
        }
        let open = self.b().open_zone(kind, iterations, repeat_items);
        self.zones.push(ZoneState {
            call: self.calls.len() - 1,
            open: Some(open),
            labels,
            next: Vec::new(),
        });
        self.end(mark);
        Ok(self.zones.len() as u32 - 1)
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
            ..
        } = match built {
            Ok(finished) if errors.is_empty() => finished,
            _ => return Err(failure(errors, vec![])),
        };
        let mut definition = document;
        definition.label = Some(self.label.clone());
        definition.locked = true;
        let version = library::version_of(
            &serde_json::to_value(&definition)
                .map_err(|e| failure(vec![whole_group(&e.to_string())], vec![]))?,
        );
        let entry = GroupEntry {
            id: library::make_ref(&self.id, &version),
            label: self.label.clone(),
            aliases: Vec::new(),
            category: self.category.clone(),
            section: Vec::new(),
            search_section: None,
            dependencies,
            definition,
            widget: None,
        };
        let file = GroupsFile {
            groups: vec![entry.clone()],
            assets: Vec::new(),
        };
        let text = serde_json::to_string(&file)
            .map_err(|e| failure(vec![whole_group(&e.to_string())], vec![]))?;
        parse_groups(&text).map_err(|e| failure(vec![whole_group(&e.to_string())], vec![]))?;
        self.check_instance(file, &entry)
    }

    /// Imports the group into a project, places an instance, and reads what the
    /// core reports about it: its links, codegen and naga.
    fn check_instance(
        &self,
        file: GroupsFile,
        entry: &GroupEntry,
    ) -> Result<Described, GroupFailure> {
        let project = GraphProject::default();
        let mut model = GraphModel::with_ids(project, IdSource::sequential());
        let imported = model
            .import_groups(std::slice::from_ref(&file))
            .map_err(|e| failure(vec![whole_group(&e.to_string())], vec![]))?;
        if imported.imported == 0 {
            return Err(failure(
                vec![whole_group(
                    "the group wasn't imported: its id names a standard library group",
                )],
                vec![],
            ));
        }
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
            TypeWire::Variable { variable } => {
                let var = self
                    .type_vars
                    .get(*variable as usize)
                    .ok_or_else(|| self.fail(format!("no type variable {variable}")))?;
                HandleType::from(var)
            }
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
    pub fn new(id: &str, label: &str, category: &str) -> GroupBuilderHandle {
        GroupBuilderHandle {
            describer: Describer::new(id, label, category),
        }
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

    #[wasm_bindgen(js_name = widthSwitch)]
    pub fn width_switch(&mut self, value_json: &str, cases_json: &str) -> Result<u32, JsError> {
        self.describer
            .width_switch(value_json, cases_json)
            .map_err(thrown)
    }

    #[wasm_bindgen(js_name = openZone)]
    pub fn open_zone(
        &mut self,
        kind: &str,
        iterations_json: &str,
        items_json: &str,
    ) -> Result<u32, JsError> {
        self.describer
            .open_zone(kind, iterations_json, items_json)
            .map_err(thrown)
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

    #[test]
    fn component_sum_finishes_with_an_entry_and_no_warnings() {
        let mut d = Describer::new("my-component-sum", "Component Sum", "vector");
        component_sum(&mut d).expect("the calls are accepted");
        let described = d.finish().expect("the group finishes");
        assert!(described.entry.id.starts_with("my-component-sum@"));
        assert_eq!(described.entry.label, "Component Sum");
        assert_eq!(described.entry.category, "vector");
        assert!(
            described.diagnostics.is_empty(),
            "{:?}",
            described.diagnostics
        );
    }

    #[test]
    fn a_second_finish_is_an_error() {
        let mut d = Describer::new("twice", "Twice", "vector");
        component_sum(&mut d).expect("the calls are accepted");
        d.finish().expect("the group finishes");
        let failure = d.finish().expect_err("the group is finished");
        assert!(failure.errors[0].message.contains("already finished"));
    }

    #[test]
    fn an_unknown_op_is_reported_at_finish_naming_its_call() {
        let mut d = Describer::new("bad-op", "Bad Op", "vector");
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
        assert_eq!(call.index, 2);
        assert!(failure.errors[0].message.contains("no-such-node"));
    }

    #[test]
    fn a_wrong_socket_type_is_reported_at_the_call_that_links_it() {
        let mut d = Describer::new("wrong-type", "Wrong Type", "vector");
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
    fn a_zone_closes_with_its_items_final_values() {
        let mut d = Describer::new("counter", "Counter", "vector");
        let t = d
            .type_variable("t", "T", r#"["f32"]"#)
            .expect("type variable");
        let start = d
            .input("start", &format!(r#"{{"type":{{"variable":{t}}}}}"#))
            .expect("input");
        let zone = d
            .open_zone(
                "repeat",
                &format!(r#"{{"socket":{start}}}"#),
                &format!(
                    r#"[{{"label":"count","type":{{"variable":{t}}},"initial":{{"socket":{start}}}}}]"#
                ),
            )
            .expect("zone opens");
        let iteration = d.zone_iteration(zone).expect("iteration");
        let count = d.zone_state(zone, "count").expect("state");
        let next = d
            .op(
                "add",
                &format!(r#"[{{"socket":{count}}},{{"socket":{iteration}}}]"#),
            )
            .expect("add");
        d.zone_set(zone, "count", &format!(r#"{{"socket":{next}}}"#))
            .expect("set");
        let finals = d.close_zone(zone).expect("zone closes");
        assert_eq!(finals.len(), 1);
        d.output(
            "count",
            &format!(r#"{{"socket":{}}}"#, finals[0]),
            &format!(r#"{{"type":{{"variable":{t}}},"label":"Count"}}"#),
        )
        .expect("output");
        let result = d.finish();
        assert!(result.is_ok(), "{:?}", result.as_ref().err());
    }
}
