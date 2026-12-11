//! A frame program as a TypeScript module, for exports that don't load the
//! core. The module's `frameValues` computes what `CompiledFrame` computes,
//! step by step, with the same arithmetic: a value is a number when it has one
//! component and an array otherwise, f32 results round with `Math.fround`,
//! integers wrap as WGSL's do, and conversions saturate or wrap as
//! `nodes/cpu.rs` defines them. Graph maths (curves, ramps) are calls into
//! `$player`, which the export provides.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use oxc_allocator::Allocator;
use oxc_codegen::Codegen;
use oxc_parser::Parser;
use oxc_span::SourceType;
use rustc_hash::FxHashMap;
use thiserror::Error;

use super::program::{
    FrameInput, FrameProgram, FrameRef, FrameSource, FrameStep, InputFrom, NodeStep, RepeatStep,
    StepKind, step_inputs,
};
use crate::enums::{MATCH, MATCH_SELECTOR, WIDTH_SWITCH, WIDTH_SWITCH_VALUE, case_handle};
use crate::nodes::cpu::{Kernel, KernelIo, LANES, Lanes};
use crate::nodes::{
    COLOR_RAMP, FALLBACK, FALLBACK_DEFAULT, FALLBACK_VALUE, INDEX_SWITCH, INDEX_SWITCH_INDEX,
    RAMP_FACTOR, RAMP_HUE, RAMP_INTERPOLATION, RAMP_SPACE, case_values, color_ramp_stops,
    index_switch_case, position_key,
};
use crate::types::{ScalarKind, WgslType};
use crate::zones::ITERATION_HANDLE;

/// Why a frame program has no TypeScript form.
#[derive(Debug, Error)]
pub enum TypeScriptError {
    #[error("the node type \"{0}\" has no TypeScript form")]
    UnsupportedNode(String),
    #[error("the frame program doesn't hold together: {0}")]
    Malformed(String),
    #[error("the emitted TypeScript doesn't parse: {0}")]
    Parse(String),
}

/// The outputs of every step outside loops, as `frameValues` gives them: each
/// output whole, then its second component.
pub fn output_refs(program: &FrameProgram) -> Vec<FrameRef> {
    let mut refs = Vec::new();
    for (step, decl) in program.steps.iter().enumerate() {
        if decl.loop_id.is_some() {
            continue;
        }
        let handles: Vec<String> = match &decl.kind {
            StepKind::Node(node) => node.output_types.keys().cloned().collect(),
            StepKind::Repeat(repeat) => repeat.items.iter().map(|i| i.id.clone()).collect(),
            StepKind::Read { .. } => vec!["value".to_owned()],
            StepKind::Texel { .. } => vec!["size".into(), "texel".into(), "levels".into()],
        };
        for output in handles {
            refs.push(FrameRef {
                step,
                output: output.clone(),
                component: None,
            });
            refs.push(FrameRef {
                step,
                output,
                component: Some(1),
            });
        }
    }
    refs
}

/// Emits `program` as a TypeScript module. Its `frameValues(inputs)` gives one
/// array per reference of `outputs`, in order; `frameRefs` names them. Printed by Oxc.
pub fn frame_program_typescript(
    program: &FrameProgram,
    outputs: &[FrameRef],
) -> Result<String, TypeScriptError> {
    let mut emitter = Emitter::new(program)?;
    emitter.needed = emitter.needed_steps(outputs)?;
    emitter.emit_scope(None)?;
    let returns = outputs
        .iter()
        .map(|r| emitter.output_value(r))
        .collect::<Result<Vec<_>, _>>()?;
    let refs: Vec<String> = outputs
        .iter()
        .map(|r| serde_json::to_string(r).map_err(|e| TypeScriptError::Malformed(e.to_string())))
        .collect::<Result<_, _>>()?;
    let source = emitter.assemble(&refs, &returns);
    format_typescript(&source)
}

fn format_typescript(source: &str) -> Result<String, TypeScriptError> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
    if let Some(first) = parsed.diagnostics.first() {
        return Err(TypeScriptError::Parse(first.to_string()));
    }
    Ok(Codegen::new().build(&parsed.program).code)
}

/// A value while emitting: known now, as `Lanes` gives it, or a name or array
/// literal in the emitted code.
#[derive(Clone, Debug)]
enum Val {
    Known(Lanes),
    Named { code: String, width: usize },
}

impl Val {
    fn width(&self) -> usize {
        match self {
            Self::Known(lanes) => lanes.n,
            Self::Named { width, .. } => *width,
        }
    }

    /// Component `i`, or `None` past the value's width (no broadcast).
    fn at(&self, i: usize) -> Option<String> {
        match self {
            Self::Known(lanes) => (i < lanes.n).then(|| num(lanes.v[i])),
            Self::Named { code, width } => match *width {
                1 => (i == 0).then(|| code.clone()),
                w if i < w => Some(format!("{code}[{i}]")),
                _ => None,
            },
        }
    }

    /// Component `i` as `Lanes::lane` gives it: a single component stands for all of them.
    fn lane(&self, i: usize) -> String {
        let at = if self.width() == 1 { 0 } else { i };
        self.at(at).unwrap_or_else(zero)
    }

    /// Component `c` of a register, zero past the width.
    fn component(&self, c: usize) -> String {
        self.at(c).unwrap_or_else(zero)
    }

    /// The expression of the whole value (an array when it has several components).
    fn code(&self) -> String {
        match self {
            Self::Known(lanes) if lanes.n == 1 => num(lanes.v[0]),
            Self::Known(_) => format!("[{}]", self.components().join(", ")),
            Self::Named { code, .. } => code.clone(),
        }
    }

    fn components(&self) -> Vec<String> {
        (0..self.width()).map(|i| self.lane(i)).collect()
    }

    /// The value as `frameValues` returns it: an array of its components.
    fn as_array(&self) -> String {
        match self {
            Self::Named { code, width } if *width > 1 => code.clone(),
            _ => format!("[{}]", self.components().join(", ")),
        }
    }
}

fn zero() -> String {
    "0".to_owned()
}

fn known_scalar(value: &Val) -> Option<f64> {
    match value {
        Val::Known(lanes) => Some(if lanes.n > 0 { lanes.v[0] } else { 0.0 }),
        Val::Named { .. } => None,
    }
}

/// A number as a TypeScript expression that reads back as the same f64.
fn num(x: f64) -> String {
    if x.is_nan() {
        "NaN".to_owned()
    } else if x == f64::INFINITY {
        "Infinity".to_owned()
    } else if x == f64::NEG_INFINITY {
        "(-Infinity)".to_owned()
    } else if x == 0.0 && x.is_sign_negative() {
        "(-0)".to_owned()
    } else if x < 0.0 {
        format!("({x:?})")
    } else {
        format!("{x:?}")
    }
}

/// `x` as a value of `kind`, as `Lanes::coerce` rounds it.
fn as_kind(kind: ScalarKind, x: &str) -> String {
    if x == "0" {
        return zero();
    }
    match kind {
        ScalarKind::F32 => format!("Math.fround({x})"),
        ScalarKind::I32 => format!("toI32({x})"),
        ScalarKind::U32 => format!("toU32({x})"),
        ScalarKind::Bool => format!("(({x}) !== 0 ? 1 : 0)"),
    }
}

/// `x` of kind `from` as kind `to`, as a conversion takes each component.
fn convert_kind(to: ScalarKind, from: ScalarKind, x: &str) -> String {
    match (to, from) {
        (ScalarKind::I32, ScalarKind::F32) => format!("satI32({x})"),
        (ScalarKind::U32, ScalarKind::F32) => format!("satU32({x})"),
        _ => as_kind(to, x),
    }
}

fn is_integer(ty: WgslType) -> bool {
    matches!(ty.kind(), ScalarKind::I32 | ScalarKind::U32)
}

/// A per-component expression over the lanes of several values.
type LaneExpr<'a> = &'a dyn Fn(&[String]) -> String;

/// `zip_lanes`: lane `i` of the inputs, a single component standing for all of them, through `expr`.
fn zip_raw(ins: &[Val], expr: LaneExpr) -> Vec<String> {
    let width = ins.iter().map(Val::width).max().unwrap_or(0);
    (0..width)
        .map(|i| {
            let args: Vec<String> = ins.iter().map(|v| v.lane(i)).collect();
            expr(&args)
        })
        .collect()
}

/// `zip_lanes` then `coerce` to `ty`: lanes past the zipped width are zero.
fn zipped(ins: &[Val], ty: WgslType, expr: LaneExpr) -> Vec<String> {
    let width = ins.iter().map(Val::width).max().unwrap_or(0);
    let kind = ty.kind();
    (0..ty.components())
        .map(|k| {
            if width != 1 && k >= width {
                return zero();
            }
            let i = if width == 1 { 0 } else { k };
            let args: Vec<String> = ins.iter().map(|v| v.lane(i)).collect();
            as_kind(kind, &expr(&args))
        })
        .collect()
}

/// A value of a single lane expression `lanes` (as `Lanes::coerce` of a mapped value takes them) to `ty`.
fn coerce_mapped(mapped: &[String], ty: WgslType) -> Vec<String> {
    let width = mapped.len();
    let kind = ty.kind();
    (0..ty.components())
        .map(|k| {
            let x = if width == 1 {
                mapped[0].clone()
            } else if k < width {
                mapped[k].clone()
            } else {
                zero()
            };
            as_kind(kind, &x)
        })
        .collect()
}

/// A left-to-right sum from zero, as the CPU code adds components.
fn sum_of(parts: &[String]) -> String {
    if parts.is_empty() {
        zero()
    } else {
        format!("(0 + {})", parts.join(" + "))
    }
}

fn length_of(components: &[String]) -> String {
    let squares: Vec<String> = components.iter().map(|c| format!("({c} * {c})")).collect();
    format!("Math.sqrt({})", sum_of(&squares))
}

/// Identifiers the module's own helpers, and the JavaScript names the output mustn't shadow.
const RESERVED: &[&str] = &[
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
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "new",
    "null",
    "return",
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
    "let",
    "static",
    "implements",
    "package",
    "protected",
    "interface",
    "private",
    "public",
    "await",
    "arguments",
    "eval",
    "undefined",
    "NaN",
    "Infinity",
    "Math",
    "Number",
    "Object",
    "inputs",
    "frameValues",
    "frameRefs",
    "FrameInputs",
    "toI32",
    "toU32",
    "satI32",
    "satU32",
    "fmax",
    "fmin",
    "nanMin",
    "nanMax",
    "roundEven",
    "powPinned",
    "smoothstep",
    "evaluateCurve",
    "evaluateRamp",
];

/// Helpers the module defines when its code calls them. Each lists the helpers it
/// calls after it, so the list is scanned once in order.
const HELPERS: &[(&str, &str)] = &[
    (
        "smoothstep",
        "function smoothstep(low: number, high: number, x: number): number {
  const t = nanMin(1, nanMax(0, (x - low) / (high - low)));
  return t * t * (3 - 2 * t);
}",
    ),
    (
        "powPinned",
        "function powPinned(a: number, b: number): number {
  if (b === 0) return 1;
  if (Number.isNaN(b) || (Math.abs(a) === 1 && Math.abs(b) === Infinity)) return NaN;
  return Math.pow(a, b);
}",
    ),
    (
        "roundEven",
        "function roundEven(n: number): number {
  if (!Number.isFinite(n)) return n;
  const f = Math.floor(n);
  const d = n - f;
  const r = d < 0.5 ? f : d > 0.5 ? f + 1 : f % 2 === 0 ? f : f + 1;
  return r === 0 && (n < 0 || Object.is(n, -0)) ? -0 : r;
}",
    ),
    (
        "nanMin",
        "function nanMin(a: number, b: number): number {
  if (Number.isNaN(a) || Number.isNaN(b)) return NaN;
  if (a === b) return a < 0 || Object.is(a, -0) ? a : b;
  return a < b ? a : b;
}",
    ),
    (
        "nanMax",
        "function nanMax(a: number, b: number): number {
  if (Number.isNaN(a) || Number.isNaN(b)) return NaN;
  if (a === b) return a < 0 || Object.is(a, -0) ? b : a;
  return a > b ? a : b;
}",
    ),
    (
        "fmax",
        "function fmax(a: number, b: number): number {
  return Number.isNaN(a) ? b : Number.isNaN(b) ? a : Math.max(a, b);
}",
    ),
    (
        "fmin",
        "function fmin(a: number, b: number): number {
  return Number.isNaN(a) ? b : Number.isNaN(b) ? a : Math.min(a, b);
}",
    ),
    (
        "satI32",
        "function satI32(n: number): number {
  return Number.isNaN(n) ? 0 : Math.min(2147483647, Math.max(-2147483648, Math.trunc(n))) + 0;
}",
    ),
    (
        "satU32",
        "function satU32(n: number): number {
  return Number.isNaN(n) ? 0 : Math.min(4294967295, Math.max(0, Math.trunc(n))) + 0;
}",
    ),
    (
        "toI32",
        "function toI32(n: number): number {
  if (!Number.isFinite(n)) return 0;
  const r = Math.trunc(n) % 4294967296;
  return (r < 0 ? r + 4294967296 : r) | 0;
}",
    ),
    (
        "toU32",
        "function toU32(n: number): number {
  if (!Number.isFinite(n)) return 0;
  const r = Math.trunc(n) % 4294967296;
  return (r < 0 ? r + 4294967296 : r) >>> 0;
}",
    ),
];

/// Lowercase identifier from a label: letters and digits, words joined by underscores.
fn sanitize(label: &str) -> String {
    let mut out = String::new();
    for c in label.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_end_matches('_').to_owned();
    if trimmed.is_empty() {
        "value".to_owned()
    } else if trimmed.starts_with(|c: char| c.is_ascii_digit()) {
        format!("v_{trimmed}")
    } else {
        trimmed
    }
}

/// A repeat step's variables in its emitted loop.
struct LoopVars {
    iteration: String,
    items: Vec<ItemVar>,
}

struct ItemVar {
    id: String,
    ty: WgslType,
    name: String,
}

/// A source's constant in the emitted code.
struct Alias {
    name: String,
    width: usize,
}

struct Emitter<'p> {
    program: &'p FrameProgram,
    /// The steps whose loop is each loop id, in order.
    bodies: FxHashMap<&'p str, Vec<usize>>,
    loops: FxHashMap<&'p str, LoopVars>,
    needed: Vec<bool>,
    vals: FxHashMap<(usize, String), Val>,
    sources: BTreeMap<FrameSource, Alias>,
    names: BTreeSet<String>,
    imports: BTreeSet<&'static str>,
    code: String,
}

impl<'p> Emitter<'p> {
    fn new(program: &'p FrameProgram) -> Result<Self, TypeScriptError> {
        let mut bodies: FxHashMap<&str, Vec<usize>> = FxHashMap::default();
        for (index, step) in program.steps.iter().enumerate() {
            if let Some(id) = &step.loop_id {
                bodies.entry(id.as_str()).or_default().push(index);
            }
        }
        let mut emitter = Self {
            program,
            bodies,
            loops: FxHashMap::default(),
            needed: Vec::new(),
            vals: FxHashMap::default(),
            sources: BTreeMap::new(),
            names: RESERVED.iter().map(|s| (*s).to_owned()).collect(),
            imports: BTreeSet::new(),
            code: String::new(),
        };
        for step in &program.steps {
            let StepKind::Repeat(repeat) = &step.kind else {
                continue;
            };
            if emitter.loops.contains_key(repeat.id.as_str()) {
                return Err(TypeScriptError::Malformed(format!(
                    "the loop \"{}\" is declared twice",
                    repeat.id
                )));
            }
            let iteration = emitter.fresh("iteration");
            let items = repeat
                .items
                .iter()
                .map(|item| ItemVar {
                    id: item.id.clone(),
                    ty: item.ty,
                    name: emitter.fresh(&format!("item {}", item.id)),
                })
                .collect();
            emitter
                .loops
                .insert(repeat.id.as_str(), LoopVars { iteration, items });
        }
        Ok(emitter)
    }

    fn fresh(&mut self, base: &str) -> String {
        let stem = sanitize(base);
        let mut name = stem.clone();
        let mut n = 2;
        while self.names.contains(&name) {
            name = format!("{stem}_{n}");
            n += 1;
        }
        self.names.insert(name.clone());
        name
    }

    /// The steps the outputs read, with every step of each loop they read.
    fn needed_steps(&self, outputs: &[FrameRef]) -> Result<Vec<bool>, TypeScriptError> {
        let mut needed = vec![false; self.program.steps.len()];
        let mut stack: Vec<usize> = outputs.iter().map(|r| r.step).collect();
        while let Some(index) = stack.pop() {
            let step = self
                .program
                .steps
                .get(index)
                .ok_or_else(|| TypeScriptError::Malformed(format!("no step {index}")))?;
            if std::mem::replace(&mut needed[index], true) {
                continue;
            }
            for input in step_inputs(step) {
                if let InputFrom::Ref { reference } = &input.from {
                    stack.push(reference.step);
                }
            }
            if let StepKind::Repeat(repeat) = &step.kind
                && let Some(body) = self.bodies.get(repeat.id.as_str())
            {
                stack.extend(body.iter().copied());
            }
        }
        Ok(needed)
    }

    /// Emits the steps of one scope (`None` for the program, else a loop's body), in order.
    fn emit_scope(&mut self, scope: Option<&str>) -> Result<(), TypeScriptError> {
        let program = self.program;
        for (index, step) in program.steps.iter().enumerate() {
            if step.loop_id.as_deref() == scope && self.needed[index] {
                self.emit_step(index, step)?;
            }
        }
        Ok(())
    }

    fn emit_step(&mut self, index: usize, step: &'p FrameStep) -> Result<(), TypeScriptError> {
        match &step.kind {
            StepKind::Node(node) => self.node(index, node),
            StepKind::Read { input, ty } => {
                self.comment("read");
                let value = self.operand(input)?;
                let value = match ty {
                    Some(to) => self.convert(value, input.ty, *to, "read"),
                    None => value,
                };
                self.vals.insert((index, "value".to_owned()), value);
                Ok(())
            }
            StepKind::Texel { size, level } => self.texel(index, size, level.as_ref()),
            StepKind::Repeat(repeat) => self.repeat(index, repeat),
        }
    }

    fn comment(&mut self, text: &str) {
        let one_line: String = text
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let _ = writeln!(self.code, "// {one_line}");
    }

    /// Declares `base` as a constant holding `lanes`: a number, or an array of several.
    fn bind(&mut self, base: &str, lanes: Vec<String>) -> Val {
        let name = self.fresh(base);
        let width = lanes.len();
        let value = if width == 1 {
            lanes[0].clone()
        } else {
            // A tuple, so that its components read as numbers.
            format!("[{}] as const", lanes.join(", "))
        };
        let _ = writeln!(self.code, "const {name} = {value};");
        Val::Named { code: name, width }
    }

    fn node(&mut self, index: usize, node: &NodeStep) -> Result<(), TypeScriptError> {
        self.comment(&format!("{} ({})", node.label, node.node_type));
        let outputs = match node.kernel.0 {
            Some(kernel) => self.kernel(node, kernel)?,
            None => self.generic(node)?,
        };
        for (name, value) in outputs {
            self.vals.insert((index, name), value);
        }
        Ok(())
    }

    fn ty_of(node: &NodeStep, id: &str) -> WgslType {
        node.input_types.get(id).copied().unwrap_or(WgslType::F32)
    }

    fn kernel(
        &mut self,
        node: &NodeStep,
        kernel: Kernel,
    ) -> Result<Vec<(String, Val)>, TypeScriptError> {
        let mut ins = Vec::new();
        for id in kernel.inputs(&node.resolved_inputs) {
            let ty = Self::ty_of(node, &id);
            if kernel.is_variadic() {
                for operand in node.operands.get(&id).into_iter().flatten() {
                    let value = self.operand(operand)?;
                    ins.push(self.convert(value, operand.ty, ty, &node.label));
                }
            } else {
                match node.inputs.get(&id) {
                    Some(input) => {
                        let value = self.operand(input)?;
                        ins.push(self.convert(value, input.ty, ty, &node.label));
                    }
                    None => ins.push(Val::Known(Lanes::scalar(0.0))),
                }
            }
        }
        let input = kernel
            .type_input()
            .map_or(WgslType::F32, |id| Self::ty_of(node, id));
        let names = kernel.outputs();
        if ins.iter().all(|v| matches!(v, Val::Known(_))) {
            let regs: Vec<Lanes> = ins
                .iter()
                .map(|v| match v {
                    Val::Known(lanes) => *lanes,
                    Val::Named { .. } => Lanes::default(),
                })
                .collect();
            let indices: Vec<u32> = (0..regs.len() as u32).collect();
            let mut out = [Lanes::default(); LANES];
            kernel.apply(
                &regs,
                &indices,
                node.output_type.into(),
                input.into(),
                &mut out,
            );
            return Ok(names
                .iter()
                .zip(out)
                .map(|(id, lanes)| ((*id).to_owned(), Val::Known(lanes)))
                .collect());
        }
        self.kernel_value(node, kernel, &ins, input)
    }

    /// A kernel node whose inputs aren't all known: the same arithmetic as its kernel, per lane.
    fn kernel_value(
        &mut self,
        node: &NodeStep,
        kernel: Kernel,
        ins: &[Val],
        input: WgslType,
    ) -> Result<Vec<(String, Val)>, TypeScriptError> {
        let out = node.output_type;
        let base = node.label.clone();
        let kind = out.kind();
        let int = is_integer(out);
        let setting = |key: &str, default: &str| {
            node.data
                .settings
                .get(key)
                .map_or_else(|| default.to_owned(), String::clone)
        };
        let typ = node.node_type.as_str();
        let unsupported = || TypeScriptError::UnsupportedNode(node.node_type.clone());
        let output = kernel.outputs()[0].to_owned();
        let one = |value: Val| Ok(vec![(output.clone(), value)]);

        match kernel {
            Kernel::Unary { .. } => {
                let expr: Expr = match (typ, int) {
                    ("sin", _) => |a| format!("Math.sin({})", a[0]),
                    ("cos", _) => |a| format!("Math.cos({})", a[0]),
                    ("tan", _) => |a| format!("Math.tan({})", a[0]),
                    ("atan", _) => |a| format!("Math.atan({})", a[0]),
                    ("floor", _) => |a| format!("Math.floor({})", a[0]),
                    ("ceil", _) => |a| format!("Math.ceil({})", a[0]),
                    ("sqrt", _) => |a| format!("Math.sqrt({})", a[0]),
                    ("log", _) => |a| format!("Math.log({})", a[0]),
                    ("exp", _) => |a| format!("Math.exp({})", a[0]),
                    ("fract", _) => |a| format!("({0} - Math.floor({0}))", a[0]),
                    ("round", _) => |a| format!("roundEven({})", a[0]),
                    ("sign", _) => |a| format!("(Number({0}) === 0 ? 0 : Math.sign({0}))", a[0]),
                    ("abs", _) => |a| format!("Math.abs({})", a[0]),
                    ("negate", _) => |a| format!("(-{})", a[0]),
                    ("not", _) => |a| format!("(Number({}) === 0 ? 1 : 0)", a[0]),
                    ("bitwise-not", true) => |a| format!("(~{})", a[0]),
                    ("bitwise-not", false) => |a| format!("(~satI32({}))", a[0]),
                    _ => return Err(unsupported()),
                };
                one(self.bind(&base, zipped(&ins[..1], out, &expr)))
            }
            Kernel::Variadic { .. } => {
                let expr: Expr = match (typ, int) {
                    ("add", _) => |a| format!("({} + {})", a[0], a[1]),
                    ("mul", true) => |a| format!("Math.imul({}, {})", a[0], a[1]),
                    ("mul", false) => |a| format!("({} * {})", a[0], a[1]),
                    ("min", _) => |a| format!("nanMin({}, {})", a[0], a[1]),
                    ("max", _) => |a| format!("nanMax({}, {})", a[0], a[1]),
                    _ => return Err(unsupported()),
                };
                let value = self.fold(&base, ins, out, expr);
                one(value)
            }
            Kernel::Binary { .. } => {
                let expr: Expr = match (typ, int) {
                    ("atan2", _) => |a| format!("Math.atan2({}, {})", a[0], a[1]),
                    ("pow", _) => |a| format!("powPinned({}, {})", a[0], a[1]),
                    ("step", _) => |a| format!("({} >= {} ? 1 : 0)", a[1], a[0]),
                    ("sub", _) => |a| format!("({} - {})", a[0], a[1]),
                    ("div", true) => |a| {
                        format!(
                            "(Number({1}) === 0 ? 0 : Math.trunc({0} / {1}))",
                            a[0], a[1]
                        )
                    },
                    ("div", false) => {
                        |a| format!("(Number({1}) === 0 ? 0 : {0} / {1})", a[0], a[1])
                    }
                    ("mod", _) => |a| format!("(Number({1}) === 0 ? 0 : {0} % {1})", a[0], a[1]),
                    _ => return Err(unsupported()),
                };
                one(self.bind(&base, zipped(&ins[..2], out, &expr)))
            }
            Kernel::Nary(_) => {
                let expr: Expr = match typ {
                    "clamp" => |a| format!("nanMin({2}, nanMax({1}, {0}))", a[0], a[1], a[2]),
                    "mix" => |a| format!("({0} * (1 - {2}) + {1} * {2})", a[0], a[1], a[2]),
                    "smoothstep" => |a| format!("smoothstep({}, {}, {})", a[0], a[1], a[2]),
                    _ => return Err(unsupported()),
                };
                let count = kernel.inputs(&[]).len().min(LANES);
                one(self.bind(&base, zipped(&ins[..count], out, &expr)))
            }
            Kernel::Dot => {
                let products = zip_raw(ins, &|a| format!("({} * {})", a[0], a[1]));
                let sum = as_kind(kind, &sum_of(&products));
                one(self.bind(&base, vec![sum; out.components()]))
            }
            Kernel::Reflect => {
                let (incident, normal) = (&ins[0], &ins[1]);
                let products: Vec<String> = zip_raw(&[normal.clone(), incident.clone()], &|a| {
                    format!("Math.fround({} * {})", a[0], a[1])
                });
                let dot = self
                    .bind("dot", vec![format!("Math.fround({})", sum_of(&products))])
                    .code();
                let lanes = zipped(&[incident.clone(), normal.clone()], out, &|a| {
                    format!("({} - 2 * {dot} * {})", a[0], a[1])
                });
                one(self.bind(&base, lanes))
            }
            Kernel::Distance => {
                let diff = zip_raw(&[ins[0].clone(), ins[1].clone()], &|a| {
                    format!("({} - {})", a[0], a[1])
                });
                let sum = format!("Math.fround({})", length_of(&diff));
                one(self.bind(&base, vec![sum]))
            }
            Kernel::Length => {
                let components = ins[0].components();
                one(self.bind(
                    &base,
                    vec![format!("Math.fround({})", length_of(&components))],
                ))
            }
            Kernel::Normalize => {
                let v = ins[0].clone();
                let len = self.bind("length", vec![length_of(&v.components())]).code();
                let lanes: Vec<String> = (0..out.components())
                    .map(|k| {
                        if v.width() != 1 && k >= v.width() {
                            return zero();
                        }
                        let i = if v.width() == 1 { 0 } else { k };
                        as_kind(kind, &format!("({} / {len})", v.lane(i)))
                    })
                    .collect();
                one(self.bind(&base, lanes))
            }
            Kernel::Cross => {
                let (a, d) = (&ins[0], &ins[1]);
                let (a0, a1, a2) = (a.lane(0), a.lane(1), a.lane(2));
                let (d0, d1, d2) = (d.lane(0), d.lane(1), d.lane(2));
                let f32_kind = WgslType::F32.kind();
                let lanes = vec![
                    as_kind(f32_kind, &format!("({a1} * {d2} - {a2} * {d1})")),
                    as_kind(f32_kind, &format!("({a2} * {d0} - {a0} * {d2})")),
                    as_kind(f32_kind, &format!("({a0} * {d1} - {a1} * {d0})")),
                ];
                one(self.bind(&base, lanes))
            }
            Kernel::Separate => {
                let v = ins[0].clone();
                let mut outs = Vec::new();
                for (i, id) in ["x", "y", "z", "w"].iter().enumerate() {
                    let value = self.bind(&format!("{base} {id}"), vec![v.component(i)]);
                    outs.push(((*id).to_owned(), value));
                }
                Ok(outs)
            }
            Kernel::ComponentCount => one(Val::Known(Lanes::scalar(input.components() as f64))),
            Kernel::Declare => {
                let lanes: Vec<String> = ins.iter().take(LANES).map(|v| v.component(0)).collect();
                one(self.bind(&base, lanes))
            }
            Kernel::Reroute => {
                let value = ins.first().cloned().unwrap_or(Val::Known(Lanes::default()));
                Ok(vec![("out".to_owned(), value)])
            }
            Kernel::Compare(_) => {
                let op = setting("op", "<");
                let js: &str = match op.as_str() {
                    "<=" => "<=",
                    "==" => "===",
                    "!=" => "!==",
                    ">=" => ">=",
                    ">" => ">",
                    _ => "<",
                };
                let expr = move |a: &[String]| format!("({} {js} {} ? 1 : 0)", a[0], a[1]);
                one(self.bind(&base, zipped(&ins[..2], out, &expr)))
            }
            Kernel::Switch => {
                let expr = |a: &[String]| format!("({} !== 0 ? {} : {})", a[0], a[2], a[1]);
                one(self.bind(&base, zipped(&ins[..3], out, &expr)))
            }
            Kernel::BooleanMath(_) => {
                let op = setting("op", "and");
                let expr = move |a: &[String]| {
                    let (x, y) = (format!("({} !== 0)", a[0]), format!("({} !== 0)", a[1]));
                    let body = match op.as_str() {
                        "or" => format!("({x} || {y})"),
                        "xor" => format!("({x} !== {y})"),
                        "nand" => format!("!({x} && {y})"),
                        "nor" => format!("!({x} || {y})"),
                        "xnor" => format!("({x} === {y})"),
                        _ => format!("({x} && {y})"),
                    };
                    format!("({body} ? 1 : 0)")
                };
                one(self.bind(&base, zipped(&ins[..2], out, &expr)))
            }
            Kernel::Reduce { any } => {
                let tests: Vec<String> = ins[0]
                    .components()
                    .into_iter()
                    .map(|x| format!("{x} !== 0"))
                    .collect();
                let body = match (any, tests.is_empty()) {
                    (true, true) => "false".to_owned(),
                    (true, false) => format!("({})", tests.join(" || ")),
                    (false, true) => "true".to_owned(),
                    (false, false) => format!("({})", tests.join(" && ")),
                };
                one(self.bind(&base, vec![format!("({body} ? 1 : 0)")]))
            }
            Kernel::Bitwise(_) => {
                let op = setting("op", "&");
                let js: &str = match op.as_str() {
                    "|" => "|",
                    "^" => "^",
                    _ => "&",
                };
                let expr = move |a: &[String]| format!("({} {js} {})", a[0], a[1]);
                one(self.bind(&base, zipped(&ins[..2], out, &expr)))
            }
            Kernel::BitShift { right } => {
                let unsigned = kind == ScalarKind::U32;
                let expr = move |a: &[String]| {
                    let by = format!("({} & 31)", a[1]);
                    match (right, unsigned) {
                        (true, true) => format!("({} >>> {by})", a[0]),
                        (true, false) => format!("({} >> {by})", a[0]),
                        (false, _) => format!("({} << {by})", a[0]),
                    }
                };
                one(self.bind(&base, zipped(&ins[..2], out, &expr)))
            }
            Kernel::Convert { round } => {
                let from = input.kind();
                let e = ins[0].clone();
                let mode = node
                    .data
                    .settings
                    .get("rounding")
                    .map_or("trunc", String::as_str);
                let lanes: Vec<String> = (0..out.components())
                    .map(|k| {
                        let mapped = if e.width() == 1 || k < e.width() {
                            let x = e.lane(k);
                            match (round, mode) {
                                (None, _) => x,
                                (Some(_), "floor") => format!("Math.floor({x})"),
                                (Some(_), "ceil") => format!("Math.ceil({x})"),
                                (Some(_), "round") => format!("roundEven({x})"),
                                (Some(_), _) => format!("Math.trunc({x})"),
                            }
                        } else {
                            zero()
                        };
                        convert_kind(kind, from, &mapped)
                    })
                    .collect();
                one(self.bind(&base, lanes))
            }
        }
    }

    /// A variadic kernel: its operands folded left, each step rounded to the result type.
    fn fold(&mut self, base: &str, ops: &[Val], ty: WgslType, expr: Expr) -> Val {
        let Some(first) = ops.first() else {
            return self.bind(base, vec![zero(); ty.components()]);
        };
        let lanes = zipped(std::slice::from_ref(first), ty, &|a| a[0].clone());
        let mut acc = self.bind(base, lanes);
        for operand in &ops[1..] {
            let lanes = zipped(&[acc.clone(), operand.clone()], ty, &expr);
            acc = self.bind(base, lanes);
        }
        acc
    }

    fn generic(&mut self, node: &NodeStep) -> Result<Vec<(String, Val)>, TypeScriptError> {
        let base = node.label.clone();
        let out = node.output_type;
        let (name, value) = match node.node_type.as_str() {
            "curve" => ("result", self.curve(node)?),
            COLOR_RAMP => ("color", self.color_ramp(node)?),
            MATCH => {
                let selector = self.input(node, MATCH_SELECTOR)?;
                let known = known_scalar(&selector).map(|v| v as i64);
                let picks = self.picks(node, case_values(&node.resolved_inputs))?;
                (
                    "result",
                    self.choose(&base, &selector.component(0), known, &picks),
                )
            }
            INDEX_SWITCH => {
                let index = self.input(node, INDEX_SWITCH_INDEX)?;
                let cases = case_values(&node.resolved_inputs);
                let count = cases.len();
                match known_scalar(&index) {
                    Some(v) => {
                        let picked = index_switch_case(count, v);
                        ("result", self.input(node, &case_handle(picked))?)
                    }
                    None => {
                        let code = format!(
                            "Math.trunc(fmin(fmax({}, 0), {}))",
                            index.component(0),
                            count.max(1) - 1
                        );
                        let picked = self.bind("index", vec![code]).code();
                        let picks = self.picks(node, cases)?;
                        ("result", self.choose(&base, &picked, None, &picks))
                    }
                }
            }
            WIDTH_SWITCH => {
                let comps = Self::ty_of(node, WIDTH_SWITCH_VALUE).components();
                ("result", self.input(node, &case_handle(comps as i64))?)
            }
            FALLBACK => {
                let chosen = if node.present.iter().any(|p| p == FALLBACK_VALUE) {
                    FALLBACK_VALUE
                } else {
                    FALLBACK_DEFAULT
                };
                let value = self.input(node, chosen)?;
                let lanes = zipped(std::slice::from_ref(&value), out, &|a| a[0].clone());
                ("result", self.bind(&base, lanes))
            }
            _ => {
                return Err(TypeScriptError::UnsupportedNode(node.node_type.clone()));
            }
        };
        Ok(node
            .output_types
            .keys()
            .map(|handle| {
                let value = if handle == name {
                    value.clone()
                } else {
                    Val::Known(Lanes::scalar(0.0))
                };
                (handle.clone(), value)
            })
            .collect())
    }

    /// The inputs for each of `cases` (a value, read through its case handle).
    fn picks(
        &mut self,
        node: &NodeStep,
        cases: Vec<i64>,
    ) -> Result<Vec<(i64, Val)>, TypeScriptError> {
        cases
            .into_iter()
            .map(|c| Ok((c, self.input(node, &case_handle(c))?)))
            .collect()
    }

    /// The value of the case whose number `selector` is, else the first case's.
    /// `known` is the selector when it's known while emitting.
    fn choose(
        &mut self,
        base: &str,
        selector: &str,
        known: Option<i64>,
        picks: &[(i64, Val)],
    ) -> Val {
        let Some((_, first)) = picks.first() else {
            return Val::Known(Lanes::scalar(0.0));
        };
        if let Some(value) = known {
            return picks
                .iter()
                .find(|(c, _)| *c == value)
                .map_or_else(|| first.clone(), |(_, v)| v.clone());
        }
        let lanes: Vec<String> = (0..first.width())
            .map(|k| {
                let mut acc = first.lane(k);
                for (c, v) in picks.iter().rev() {
                    acc = format!("({selector} === {c} ? {} : {acc})", v.lane(k));
                }
                acc
            })
            .collect();
        self.bind(base, lanes)
    }

    /// An input of a node, converted to the type the node reads it as. Unlinked inputs are zero.
    fn input(&mut self, node: &NodeStep, id: &str) -> Result<Val, TypeScriptError> {
        match node.inputs.get(id) {
            Some(input) => {
                let value = self.operand(input)?;
                Ok(self.convert(value, input.ty, Self::ty_of(node, id), &node.label))
            }
            None => Ok(Val::Known(Lanes::scalar(0.0))),
        }
    }

    /// A param as the node's CPU code reads it: converted to a float, its first component taken by the caller.
    fn param(&mut self, node: &NodeStep, key: &str) -> Result<Val, TypeScriptError> {
        match node.params.get(key) {
            Some(input) => {
                let value = self.operand(input)?;
                Ok(self.convert(value, input.ty, WgslType::F32, &node.label))
            }
            None => Ok(Val::Known(Lanes::scalar(0.0))),
        }
    }

    fn curve(&mut self, node: &NodeStep) -> Result<Val, TypeScriptError> {
        let points = node
            .data
            .curve
            .clone()
            .unwrap_or_else(crate::curve::linear_curve);
        let points_json = serde_json::to_string(&points)
            .map_err(|e| TypeScriptError::Malformed(e.to_string()))?;
        let points_name = self.fresh("curve points");
        let _ = writeln!(self.code, "const {points_name} = {points_json};");
        let value = self.input(node, "value")?;
        let factor = self.input(node, "factor")?.component(0);
        self.imports.insert("evaluateCurve");
        let mapped: Vec<String> = (0..value.width())
            .map(|j| {
                let x = value.component(j);
                format!("({x} * (1 - {factor}) + evaluateCurve({points_name}, {x}) * {factor})")
            })
            .collect();
        let lanes = coerce_mapped(&mapped, node.output_type);
        Ok(self.bind(&node.label, lanes))
    }

    fn color_ramp(&mut self, node: &NodeStep) -> Result<Val, TypeScriptError> {
        let width = node.output_type.components();
        let stops = color_ramp_stops(&node.data);
        let mut colors = Vec::with_capacity(stops.len());
        for (index, stop) in stops.iter().enumerate() {
            let color = self.input(node, &stop.id)?;
            let at = |i: usize, default: &str| color.at(i).unwrap_or_else(|| default.to_owned());
            let alpha = if width == 4 {
                at(3, "1")
            } else {
                "1".to_owned()
            };
            let position = self.param(node, &position_key(index))?.component(0);
            colors.push(format!(
                "{{ position: {position}, color: [{}, {}, {}, {alpha}] }}",
                at(0, "0"),
                at(1, "0"),
                at(2, "0")
            ));
        }
        let factor = self.input(node, RAMP_FACTOR)?.component(0);
        let interpolation = self.input(node, RAMP_INTERPOLATION)?.component(0);
        let space = self.input(node, RAMP_SPACE)?.component(0);
        let hue = self.input(node, RAMP_HUE)?.component(0);
        self.imports.insert("evaluateRamp");
        let color = self.fresh(&format!("{} colour", node.label));
        let _ = writeln!(
            self.code,
            "const {color} = evaluateRamp([{}], {factor}, {{ interpolation: {interpolation}, space: {space}, hue: {hue} }});",
            colors.join(", ")
        );
        let lanes: Vec<String> = (0..width)
            .map(|k| as_kind(node.output_type.kind(), &format!("{color}[{k}]")))
            .collect();
        Ok(self.bind(&node.label, lanes))
    }

    /// A texel of a texture's size at a level, as `CompiledFrame` gives it.
    fn texel(
        &mut self,
        index: usize,
        size: &FrameInput,
        level: Option<&FrameInput>,
    ) -> Result<(), TypeScriptError> {
        self.comment("texture size at a level");
        let size = self.operand(size)?;
        let at = |i: usize| size.at(i);
        let base = at(0).unwrap_or_else(|| "1".to_owned());
        let tall = at(1).unwrap_or_else(|| "1".to_owned());
        let levels = at(2).unwrap_or_else(|| "1".to_owned());
        let wanted = match level {
            Some(level) => {
                let value = self.operand(level)?;
                self.convert(value, level.ty, WgslType::I32, "level")
                    .component(0)
            }
            None => zero(),
        };
        let clamped = self
            .bind(
                "level",
                vec![format!("fmin(fmax({wanted}, 0), {levels} - 1)")],
            )
            .code();
        let width = self
            .bind(
                "texel width",
                vec![format!(
                    "fmax(Math.floor({base} / Math.pow(2, {clamped})), 1)"
                )],
            )
            .code();
        let height = self
            .bind(
                "texel height",
                vec![format!(
                    "fmax(Math.floor({tall} / Math.pow(2, {clamped})), 1)"
                )],
            )
            .code();
        let size_value = self.bind("texel size", vec![width.clone(), height.clone()]);
        let texel = self.bind(
            "texel",
            vec![
                format!("Math.fround(1 / {width})"),
                format!("Math.fround(1 / {height})"),
            ],
        );
        let levels_value = self.bind("texel levels", vec![levels]);
        self.vals.insert((index, "size".to_owned()), size_value);
        self.vals.insert((index, "texel".to_owned()), texel);
        self.vals.insert((index, "levels".to_owned()), levels_value);
        Ok(())
    }

    /// A repeat zone: its loop over the body's steps, with the items updated after each iteration.
    fn repeat(&mut self, index: usize, repeat: &RepeatStep) -> Result<(), TypeScriptError> {
        self.comment(&format!("loop {}", repeat.id));
        let (iteration, items) = {
            let vars = self
                .loops
                .get(repeat.id.as_str())
                .ok_or_else(|| TypeScriptError::Malformed(format!("no loop \"{}\"", repeat.id)))?;
            (
                vars.iteration.clone(),
                vars.items
                    .iter()
                    .map(|i| (i.id.clone(), i.ty, i.name.clone()))
                    .collect::<Vec<_>>(),
            )
        };
        let wanted = {
            let value = self.operand(&repeat.iterations)?;
            self.convert(value, repeat.iterations.ty, WgslType::I32, "count")
                .component(0)
        };
        let count = self
            .bind(
                "count",
                vec![format!("Math.min(Math.max({wanted}, 0), {})", repeat.max)],
            )
            .code();
        for (item, (_, ty, name)) in repeat.items.iter().zip(&items) {
            let value = self.operand(&item.initial)?;
            let value = self.convert(value, item.initial.ty, *ty, "initial");
            let _ = writeln!(self.code, "let {name} = {};", value.code());
        }
        let _ = writeln!(
            self.code,
            "for (let {iteration} = 0; {iteration} < {count}; {iteration}++) {{"
        );
        self.emit_scope(Some(repeat.id.as_str()))?;
        let mut nexts = Vec::with_capacity(items.len());
        for (item, (_, ty, _)) in repeat.items.iter().zip(&items) {
            let value = self.operand(&item.next)?;
            let value = self.convert(value, item.next.ty, *ty, "next");
            nexts.push(value.code());
        }
        for ((_, _, name), next) in items.iter().zip(&nexts) {
            let _ = writeln!(self.code, "{name} = {next};");
        }
        self.code.push_str("}\n");
        for (id, ty, name) in items {
            let width = ty.components();
            self.vals
                .insert((index, id), Val::Named { code: name, width });
        }
        Ok(())
    }

    /// A reference's value as the step reads it: a whole value, or one component of it.
    fn operand(&mut self, input: &FrameInput) -> Result<Val, TypeScriptError> {
        Ok(match &input.from {
            InputFrom::Literal { literal } => Val::Known(Lanes::of(literal)),
            InputFrom::Ref { reference } => {
                let key = (reference.step, reference.output.clone());
                let value = self.vals.get(&key).cloned().ok_or_else(|| {
                    TypeScriptError::Malformed(format!(
                        "step {} has no output \"{}\" emitted before it is read: {:?}",
                        reference.step, reference.output, self.program.steps[reference.step]
                    ))
                })?;
                match reference.component {
                    None => value,
                    Some(c) => match value {
                        Val::Known(lanes) => {
                            Val::Known(Lanes::scalar(if c < lanes.n { lanes.v[c] } else { 0.0 }))
                        }
                        Val::Named { .. } => Val::Named {
                            code: value.component(c),
                            width: 1,
                        },
                    },
                }
            }
            InputFrom::Source { source } => self.source(source, input.ty),
            InputFrom::Loop { loop_id, item } => match self.loops.get(loop_id.as_str()) {
                None => Val::Known(Lanes::scalar(0.0)),
                Some(vars) if item.as_str() == ITERATION_HANDLE => Val::Named {
                    code: vars.iteration.clone(),
                    width: 1,
                },
                Some(vars) => match vars.items.iter().find(|i| &i.id == item) {
                    Some(var) => Val::Named {
                        code: var.name.clone(),
                        width: var.ty.components(),
                    },
                    None => Val::Known(Lanes::scalar(0.0)),
                },
            },
        })
    }

    /// The value of a source, bound once to a constant read from `inputs`.
    fn source(&mut self, source: &FrameSource, ty: WgslType) -> Val {
        if let Some(alias) = self.sources.get(source) {
            return Val::Named {
                code: alias.name.clone(),
                width: alias.width,
            };
        }
        let width = match source {
            FrameSource::Canvas | FrameSource::PassSize => 2,
            FrameSource::TextureSize(_) => 3,
            FrameSource::Uniform(_) => ty.components(),
            FrameSource::Time
            | FrameSource::Delta
            | FrameSource::Frame
            | FrameSource::Iteration(_) => 1,
        };
        let name = self.fresh(&format!("in {source}"));
        self.sources.insert(
            source.clone(),
            Alias {
                name: name.clone(),
                width,
            },
        );
        Val::Named { code: name, width }
    }

    /// `value` converted to `to` from `from`: a constant for a known value, else a bound one.
    fn convert(&mut self, value: Val, from: WgslType, to: WgslType, base: &str) -> Val {
        if let Val::Known(lanes) = &value {
            return Val::Known(lanes.convert(from.into(), to.into()));
        }
        let lanes = (0..to.components())
            .map(|k| convert_kind(to.kind(), from.kind(), &value.lane(k)))
            .collect();
        self.bind(base, lanes)
    }

    fn output_value(&self, reference: &FrameRef) -> Result<String, TypeScriptError> {
        let value = self
            .vals
            .get(&(reference.step, reference.output.clone()))
            .ok_or_else(|| {
                TypeScriptError::Malformed(format!(
                    "step {} has no output \"{}\"",
                    reference.step, reference.output
                ))
            })?;
        Ok(match reference.component {
            None => value.as_array(),
            Some(c) => format!("[{}]", value.component(c)),
        })
    }

    /// The module's source: imports, the input type, the references, and `frameValues`.
    fn assemble(&self, refs: &[String], returns: &[String]) -> String {
        let mut fields = String::new();
        // The input groups read by key; each is an index signature, so the inputs
        // are the export's `EmittedFrameInputs` (named keys would not be).
        let mut groups: BTreeSet<&str> = BTreeSet::new();
        let mut aliases = String::new();
        for (source, alias) in &self.sources {
            let (access, field, ts) = match source {
                FrameSource::Time => (
                    "inputs.time".to_owned(),
                    "time".to_owned(),
                    "number".to_owned(),
                ),
                FrameSource::Delta => (
                    "inputs.delta".to_owned(),
                    "delta".to_owned(),
                    "number".to_owned(),
                ),
                FrameSource::Frame => (
                    "inputs.frame".to_owned(),
                    "frame".to_owned(),
                    "number".to_owned(),
                ),
                FrameSource::Canvas => (
                    "inputs.canvas".to_owned(),
                    "canvas".to_owned(),
                    "readonly [number, number]".to_owned(),
                ),
                FrameSource::PassSize => (
                    "inputs.passSize".to_owned(),
                    "passSize".to_owned(),
                    "readonly [number, number]".to_owned(),
                ),
                FrameSource::Iteration(id) => {
                    groups.insert("iterations");
                    (
                        format!("(inputs.iterations[{}] ?? 0)", json(id)),
                        String::new(),
                        String::new(),
                    )
                }
                FrameSource::TextureSize(id) => {
                    groups.insert("textureSizes");
                    (
                        format!(
                            "(inputs.textureSizes[{}] as readonly [number, number, number])",
                            json(id)
                        ),
                        String::new(),
                        String::new(),
                    )
                }
                FrameSource::Uniform(name) => {
                    groups.insert("uniforms");
                    // The inputs give every uniform as its components, so a missing one is zeros of its width.
                    // A single component is a scalar in the code, as `Val::Named` of width 1.
                    let access = if alias.width == 1 {
                        format!("(inputs.uniforms[{}]?.[0] ?? 0)", json(name))
                    } else {
                        let components = vec!["0"; alias.width].join(", ");
                        let tuple = vec!["number"; alias.width].join(", ");
                        format!(
                            "((inputs.uniforms[{}] ?? [{components}]) as readonly [{tuple}])",
                            json(name),
                        )
                    };
                    (access, String::new(), String::new())
                }
            };
            if !field.is_empty() {
                let _ = writeln!(fields, "  {field}: {ts};");
            }
            let _ = writeln!(aliases, "  const {} = {access};", alias.name);
        }
        for group in &groups {
            let signature = match *group {
                "iterations" => "[id: string]: number | undefined;",
                "textureSizes" => "[id: string]: readonly [number, number, number];",
                _ => "[name: string]: readonly number[] | undefined;",
            };
            let _ = writeln!(fields, "  {group}: {{ {signature} }};");
        }
        let mut out = String::new();
        let imports: Vec<&str> = self.imports.iter().copied().collect();
        if !imports.is_empty() {
            let _ = writeln!(out, "import {{ {} }} from \"$player\";", imports.join(", "));
        }
        let _ = writeln!(out, "export interface FrameInputs {{\n{fields}}}");
        let _ = writeln!(
            out,
            "export const frameRefs = [{}] as const;",
            refs.join(", ")
        );
        let mut helpers = Vec::new();
        let mut scan = self.code.clone();
        for (name, source) in HELPERS {
            if scan.contains(&format!("{name}(")) {
                scan.push_str(source);
                helpers.push(*source);
            }
        }
        let _ = writeln!(
            out,
            "export function frameValues(inputs: FrameInputs): (readonly number[])[] {{\n{aliases}{}  return [{}];\n}}",
            self.code,
            returns.join(", ")
        );
        for helper in helpers {
            out.push_str(helper);
            out.push('\n');
        }
        out
    }
}

/// A TypeScript function type for kernel expressions over their operands.
type Expr = fn(&[String]) -> String;

fn json(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}
