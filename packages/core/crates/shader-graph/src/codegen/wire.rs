//! A render plan as the runtime reads it: the field names and shapes the
//! runtime package consumes. Frame programs serialise themselves (`FrameProgram`).

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::ser::{Serialize, SerializeMap, Serializer};
use serde_json::{Map, Value, json};

use super::glsl::GlslProgram;
use super::literals::{UniformInput, UniformValue};
use super::plan::{
    CopyDecl, LoopDecl, LoopItem, PassDecl, PlanNode, RenderPlan, ResourceDecl, WrittenPass,
};
use super::program::{
    BufferAccess, ComputeDomain, ComputeProgram, DomainSource, PassProgram, ProgramBuffer,
    ProgramSampler, ProgramStorage, ProgramTexture, ShaderProgram, UniformBlock, UniformField,
    UniformScalar,
};
use super::target::SimulationStage;
use super::uniform_names::{UniformId, UniformNames};
use crate::frame::FrameRef;
use crate::passes::{
    FrameArg, RenderItemDraw, SizeBase, StateRead, TextureSize, TextureSource, TrackerDecl,
};
use crate::types::{InputValue, WgslType};

/// The whole plan's JSON: `resources`, `passes` (a tree of passes and loops),
/// `uniforms`, `uniformInputs` and `frame`.
pub fn render_plan_json(plan: &RenderPlan) -> Value {
    let mut value = render_plan_wire_json(plan);
    value["uniformInputs"] = uniform_inputs_json(&plan.uniform_inputs, &plan.frame.names);
    value["frame"] = serde_json::to_value(&plan.frame).unwrap_or(Value::Null);
    value
}

/// The plan as a front end receives it: `resources`, `passes` and `uniforms`.
/// The frame program stays in the core, which evaluates it, and the uniform
/// inputs have their own query, so neither is copied out with every plan.
pub fn render_plan_wire_json(plan: &RenderPlan) -> Value {
    json!({
        "resources": plan.resources.iter().map(resource_json).collect::<Vec<_>>(),
        "passes": plan.passes.iter().map(plan_node_json).collect::<Vec<_>>(),
        "uniforms": uniforms_json(&plan.uniforms, &plan.frame.names),
    })
}

/// The serial the next pass's text takes when it is first written. Serials are unique in the process.
static NEXT_SERIAL: AtomicU64 = AtomicU64::new(1);

/// `render_plan_wire_json` as text, each pass's written once and shared by
/// the plans reusing it.
pub fn render_plan_wire_text(plan: &RenderPlan) -> serde_json::Result<String> {
    Ok(plan_wire_text(plan, None)?.0)
}

/// `render_plan_wire_text` for a front end that holds the passes of an earlier plan by serial:
/// a pass whose serial is in `kept` is written as `{"kept":<serial>}`, any other with its
/// `"serial":<serial>` as its first field. Also returns the serial of every pass the plan
/// names, which the front end holds once it has this text.
pub fn render_plan_wire_text_shared(
    plan: &RenderPlan,
    kept: &HashSet<u64>,
) -> serde_json::Result<(String, Vec<u64>)> {
    plan_wire_text(plan, Some(kept))
}

fn plan_wire_text(
    plan: &RenderPlan,
    kept: Option<&HashSet<u64>>,
) -> serde_json::Result<(String, Vec<u64>)> {
    let mut out = String::from("{\"resources\":");
    out.push_str(&serde_json::to_string(
        &plan.resources.iter().map(resource_json).collect::<Vec<_>>(),
    )?);
    out.push_str(",\"passes\":");
    let mut passes = Passes {
        kept,
        serials: Vec::new(),
    };
    write_nodes(&mut out, &plan.passes, &mut passes)?;
    out.push_str(",\"uniforms\":");
    out.push_str(&serde_json::to_string(&UniformsWire(plan))?);
    out.push('}');
    Ok((out, passes.serials))
}

/// How the passes of a plan's text are written: whole, or shared with a front end that holds some.
struct Passes<'a> {
    /// The serials the front end holds; `None` writes every pass whole, with no serial.
    kept: Option<&'a HashSet<u64>>,
    /// Every pass's serial, collected when `kept` is set.
    serials: Vec<u64>,
}

/// A pass's wire text, written once, with its serial.
fn pass_written(pass: &PassDecl) -> serde_json::Result<&WrittenPass> {
    Ok(match pass.wire.0.get() {
        Some(written) => written,
        None => {
            let text = serde_json::to_string(&PassWire(pass))?;
            let serial = NEXT_SERIAL.fetch_add(1, Ordering::Relaxed);
            pass.wire.0.get_or_init(|| WrittenPass { serial, text })
        }
    })
}

/// A pass as `pass_json` has it, written without copying its code into a tree first.
struct PassWire<'a>(&'a PassDecl);

impl Serialize for PassWire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let pass = self.0;
        let mut object = serializer.serialize_map(None)?;
        object.serialize_entry("id", &pass.id)?;
        match &pass.program {
            PassProgram::Render(_) => object.serialize_entry("kind", "render")?,
            PassProgram::Compute(_) => object.serialize_entry("kind", "compute")?,
        }
        object.serialize_entry("program", &ProgramWire(&pass.program))?;
        object.serialize_entry("reads", &pass.reads)?;
        object.serialize_entry("writes", &pass.writes)?;
        if let Some(simulation) = &pass.simulation {
            let mut sim = json!({ "id": simulation.id });
            if let Some(stage) = simulation.stage {
                sim["stage"] = json!(stage_id(stage));
            }
            object.serialize_entry("simulation", &sim)?;
        }
        object.end()
    }
}

/// A pass's program as `program_json` and `compute_program_json` have it.
struct ProgramWire<'a>(&'a PassProgram);

impl Serialize for ProgramWire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_map(None)?;
        match self.0 {
            PassProgram::Render(program) => {
                object.serialize_entry("code", &program.code)?;
                object.serialize_entry("vertexEntry", &program.vertex_entry)?;
                object.serialize_entry("fragmentEntry", &program.fragment_entry)?;
                object.serialize_entry("frame", &block_json(&program.frame, None))?;
                object.serialize_entry("uniforms", &block_json(&program.uniforms, None))?;
                object.serialize_entry(
                    "frameValues",
                    &block_json(&program.frame_values, Some(&program.frame_value_refs)),
                )?;
                object.serialize_entry("textures", &textures_json(&program.textures))?;
                object.serialize_entry("samplers", &samplers_json(&program.samplers))?;
                if let Some(targets) = &program.targets {
                    let targets: Vec<Value> = targets.iter().map(|t| wgsl_type_json(*t)).collect();
                    object.serialize_entry("targets", &targets)?;
                }
                if let Some(buffers) = buffers_json(&program.buffers) {
                    object.serialize_entry("buffers", &buffers)?;
                }
                match &program.glsl {
                    None => {}
                    Some(Ok(glsl)) => object.serialize_entry("glsl", &GlslWire(glsl))?,
                    Some(Err(error)) => {
                        object.serialize_entry("glsl", &json!({ "error": error }))?;
                    }
                }
            }
            PassProgram::Compute(program) => {
                object.serialize_entry("code", &program.code)?;
                object.serialize_entry("entry", &program.entry)?;
                object.serialize_entry("workgroupSize", &program.workgroup_size)?;
                object.serialize_entry("frame", &block_json(&program.frame, None))?;
                object.serialize_entry("uniforms", &block_json(&program.uniforms, None))?;
                object.serialize_entry(
                    "frameValues",
                    &block_json(&program.frame_values, Some(&program.frame_value_refs)),
                )?;
                object.serialize_entry("textures", &textures_json(&program.textures))?;
                object.serialize_entry("samplers", &samplers_json(&program.samplers))?;
                object.serialize_entry("storage", &storage_json(&program.storage))?;
                object.serialize_entry("workgroupMemory", &program.workgroup_memory)?;
                object.serialize_entry("domain", &domain_json(&program.domain))?;
                if let Some(buffers) = buffers_json(&program.buffers) {
                    object.serialize_entry("buffers", &buffers)?;
                }
            }
        }
        object.end()
    }
}

/// A program's GLSL as `glsl_json` has it.
struct GlslWire<'a>(&'a GlslProgram);

impl Serialize for GlslWire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let glsl = self.0;
        let mut object = serializer.serialize_map(None)?;
        object.serialize_entry("vertexSource", &glsl.vertex_source)?;
        object.serialize_entry("fragmentSource", &glsl.fragment_source)?;
        let blocks: Vec<Value> = glsl
            .blocks
            .iter()
            .map(|b| json!({ "binding": b.binding, "name": b.name }))
            .collect();
        object.serialize_entry("blocks", &blocks)?;
        let samplers: Vec<Value> = glsl
            .samplers
            .iter()
            .map(|s| json!({ "name": s.name, "texture": s.texture, "sampler": s.sampler }))
            .collect();
        object.serialize_entry("samplers", &samplers)?;
        object.end()
    }
}

/// The steps of the frame program that `text`, JSON of a plan or part of one, names. Only the
/// walks below are checked against it.
#[cfg(test)]
fn steps_in(text: &str) -> Vec<usize> {
    const KEY: &str = "\"step\":";
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(KEY) {
        rest = &rest[at + KEY.len()..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if let Ok(step) = rest[..digits].parse() {
            out.push(step);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

#[cfg(test)]
fn same_steps(walked: &[usize], json: &Value) {
    let mut walked = walked.to_vec();
    walked.sort_unstable();
    walked.dedup();
    assert_eq!(walked, steps_in(&json.to_string()), "{json}");
}

fn arg_steps(arg: &FrameArg, out: &mut Vec<usize>) {
    if let FrameArg::Frame(reference) = arg {
        out.push(reference.step);
    }
}

fn size_steps(size: &TextureSize, out: &mut Vec<usize>) {
    match size {
        TextureSize::Scale { scale, .. } => arg_steps(scale, out),
        TextureSize::Pixels { width, height } => {
            arg_steps(width, out);
            arg_steps(height, out);
        }
    }
}

/// The steps of the frame program a texture resolution's source names, as references.
pub(super) fn resolution_refs(resolution: &crate::passes::TextureResolution) -> Vec<&FrameRef> {
    fn arg<'a>(arg: &'a FrameArg, out: &mut Vec<&'a FrameRef>) {
        if let FrameArg::Frame(reference) = arg {
            out.push(reference);
        }
    }
    fn size<'a>(size: &'a TextureSize, out: &mut Vec<&'a FrameRef>) {
        match size {
            TextureSize::Scale { scale, .. } => arg(scale, out),
            TextureSize::Pixels { width, height } => {
                arg(width, out);
                arg(height, out);
            }
        }
    }
    fn source<'a>(found: &'a TextureSource, out: &mut Vec<&'a FrameRef>) {
        match found {
            TextureSource::Media { time, .. } => {
                if let Some(time) = time {
                    arg(time, out);
                }
            }
            TextureSource::Render { size: of, draw, .. } => {
                size(of, out);
                if let Some(like) = draw.as_ref().and_then(|d| d.like.as_deref()) {
                    source(like, out);
                }
            }
            TextureSource::State { size: of, .. } | TextureSource::Compute { size: of, .. } => {
                size(of, out);
            }
            TextureSource::Loop(item) => size(&item.size, out),
            TextureSource::Array { .. } | TextureSource::Empty => {}
        }
    }
    let mut out = Vec::new();
    source(resolution.source_ref(), &mut out);
    out
}

fn source_steps(source: &TextureSource, out: &mut Vec<usize>) {
    match source {
        TextureSource::Media { time, .. } => {
            if let Some(time) = time {
                arg_steps(time, out);
            }
        }
        TextureSource::Render { size, draw, .. } => {
            size_steps(size, out);
            if let Some(like) = draw.as_ref().and_then(|d| d.like.as_deref()) {
                source_steps(like, out);
            }
        }
        TextureSource::State { size, .. } | TextureSource::Compute { size, .. } => {
            size_steps(size, out);
        }
        TextureSource::Loop(item) => size_steps(&item.size, out),
        TextureSource::Array { .. } | TextureSource::Empty => {}
    }
}

fn program_steps(
    refs: &std::collections::BTreeMap<String, FrameRef>,
    textures: &[ProgramTexture],
    out: &mut Vec<usize>,
) {
    out.extend(refs.values().map(|r| r.step));
    for texture in textures {
        source_steps(&texture.source, out);
    }
}

/// The steps a pass names, found once and kept with its wire text, which later plans reusing the
/// pass share.
fn pass_steps(pass: &PassDecl) -> &[usize] {
    pass.wire.1.get_or_init(|| {
        let mut out = Vec::new();
        match &pass.program {
            PassProgram::Render(program) => {
                program_steps(&program.frame_value_refs, &program.textures, &mut out);
            }
            PassProgram::Compute(program) => {
                program_steps(&program.frame_value_refs, &program.textures, &mut out);
                if let DomainSource::Size(size) = &program.domain.of {
                    size_steps(size, &mut out);
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        #[cfg(test)]
        same_steps(&out, &pass_json(pass));
        out.into()
    })
}

fn loop_head_steps(decl: &LoopDecl, out: &mut Vec<usize>) {
    let mut found = Vec::new();
    arg_steps(&decl.iterations, &mut found);
    for item in &decl.items {
        size_steps(&item.size, &mut found);
    }
    for buffer in &decl.buffers {
        arg_steps(&buffer.length, &mut found);
    }
    #[cfg(test)]
    same_steps(&found, &loop_head_json(decl));
    out.extend(found);
}

fn copy_steps(copy: &CopyDecl, out: &mut Vec<usize>) {
    let mut found = Vec::new();
    if let Some((_, skip)) = &copy.keep {
        arg_steps(skip, &mut found);
    }
    #[cfg(test)]
    same_steps(&found, &copy_json(copy));
    out.extend(found);
}

/// The steps the passes and loops of `nodes` name.
pub(super) fn steps_named_by_nodes(nodes: &[PlanNode], out: &mut Vec<usize>) {
    for node in nodes {
        match node {
            PlanNode::Pass(pass) => out.extend_from_slice(pass_steps(pass)),
            PlanNode::Loop(decl) => {
                loop_head_steps(decl, out);
                for list in [&decl.start, &decl.body, &decl.next] {
                    steps_named_by_nodes(list, out);
                }
            }
            PlanNode::Copy(copy) => copy_steps(copy, out),
        }
    }
}

/// The steps a resource's size names.
pub(super) fn steps_named_by_resource(resource: &ResourceDecl, out: &mut Vec<usize>) {
    let mut found = Vec::new();
    match resource {
        ResourceDecl::Transient { size, .. }
        | ResourceDecl::State { size, .. }
        | ResourceDecl::Loop { size, .. } => size_steps(size, &mut found),
        ResourceDecl::Media { time, .. } => {
            if let Some(time) = time {
                arg_steps(time, &mut found);
            }
        }
        ResourceDecl::Buffer { length, .. } | ResourceDecl::StateBuffer { length, .. } => {
            arg_steps(length, &mut found);
        }
        ResourceDecl::Array { .. }
        | ResourceDecl::Empty { .. }
        | ResourceDecl::Tracked { .. }
        | ResourceDecl::LoopBuffer { .. } => {}
    }
    #[cfg(test)]
    same_steps(&found, &resource_json(resource));
    out.extend(found);
}

/// The steps a tracker's smoothing and its video's linked time read.
pub(super) fn steps_named_by_tracker(tracker: &TrackerDecl, out: &mut Vec<usize>) {
    arg_steps(&tracker.smoothing, out);
    if let Some(time) = tracker.video.as_ref().and_then(|video| video.time.as_ref()) {
        arg_steps(time, out);
    }
}

fn write_nodes(
    out: &mut String,
    nodes: &[PlanNode],
    passes: &mut Passes<'_>,
) -> serde_json::Result<()> {
    out.push('[');
    for (i, node) in nodes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        match node {
            PlanNode::Pass(pass) => {
                let written = pass_written(pass)?;
                match passes.kept {
                    None => out.push_str(&written.text),
                    Some(kept) => {
                        passes.serials.push(written.serial);
                        if kept.contains(&written.serial) {
                            out.push_str("{\"kept\":");
                            out.push_str(&written.serial.to_string());
                            out.push('}');
                        } else {
                            out.push_str("{\"serial\":");
                            out.push_str(&written.serial.to_string());
                            // The text's own object, without its opening brace.
                            let body = &written.text[1..];
                            if body.len() > 1 {
                                out.push(',');
                            }
                            out.push_str(body);
                        }
                    }
                }
            }
            PlanNode::Loop(decl) => {
                let mut head = serde_json::to_string(&loop_head_json(decl))?;
                head.pop();
                out.push_str(&head);
                for (key, list) in [
                    ("start", &decl.start),
                    ("body", &decl.body),
                    ("next", &decl.next),
                ] {
                    out.push_str(",\"");
                    out.push_str(key);
                    out.push_str("\":");
                    write_nodes(out, list, passes)?;
                }
                out.push('}');
            }
            PlanNode::Copy(copy) => out.push_str(&serde_json::to_string(&copy_json(copy))?),
        }
    }
    out.push(']');
    Ok(())
}

fn uniform_inputs_json(inputs: &[(UniformId, UniformInput)], names: &UniformNames) -> Value {
    Value::Object(
        inputs
            .iter()
            .map(|(name, input)| {
                let mut object = json!({
                    "node": input.node,
                    "input": input.input,
                    "type": input.ty.wgsl_name(),
                });
                if let Some(fallback) = &input.fallback {
                    object["fallback"] = input_value_json(fallback);
                }
                (names.name(*name).to_string(), object)
            })
            .collect(),
    )
}

/// An input's fallback as the saved format writes it: a number or bool, or the
/// components that are set.
fn input_value_json(value: &InputValue) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// The uniforms as `uniforms_json` gives them, written with no copy of the names.
struct UniformsWire<'a>(&'a RenderPlan);

impl Serialize for UniformsWire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let names = &self.0.frame.names;
        let mut map = serializer.serialize_map(Some(self.0.uniforms.len()))?;
        for (id, value) in &self.0.uniforms {
            let name = names.name(*id);
            match value.values.as_slice() {
                [one] => map.serialize_entry(&*name, one)?,
                many => map.serialize_entry(&*name, many)?,
            }
        }
        map.end()
    }
}

fn uniforms_json(uniforms: &[(UniformId, UniformValue)], names: &UniformNames) -> Value {
    Value::Object(
        uniforms
            .iter()
            .map(|(name, value)| (names.name(*name).to_string(), uniform_value_json(value)))
            .collect(),
    )
}

/// A uniform's value: a number for one component, an array of them otherwise.
pub(crate) fn uniform_value_json(value: &UniformValue) -> Value {
    match value.values.as_slice() {
        [one] => json!(*one),
        many => Value::Array(many.iter().map(|c| json!(*c)).collect()),
    }
}

fn resource_json(resource: &ResourceDecl) -> Value {
    match resource {
        ResourceDecl::Transient {
            id,
            size,
            format,
            mips,
        } => {
            let mut object = json!({
                "id": id,
                "kind": "transient",
                "size": size_json(size),
                "format": format.id(),
            });
            if *mips {
                object["mips"] = json!(true);
            }
            object
        }
        ResourceDecl::Media {
            id,
            asset,
            video,
            time,
        } => {
            let mut object = json!({ "id": id, "kind": "media", "asset": asset });
            if let Some(video) = video {
                object["video"] = serde_json::to_value(video).unwrap_or(Value::Null);
            }
            if let Some(time) = time {
                object["time"] = frame_arg_json(time);
            }
            object
        }
        ResourceDecl::Array {
            id,
            node,
            handle,
            length,
        } => json!({
            "id": id,
            "kind": "array",
            "node": node,
            "handle": handle,
            "length": length,
        }),
        ResourceDecl::State {
            id,
            texture,
            read,
            format,
            size,
            simulation,
        } => json!({
            "id": id,
            "kind": "state",
            "texture": texture,
            "read": state_read_id(*read),
            "format": format.id(),
            "size": size_json(size),
            "simulation": simulation,
        }),
        ResourceDecl::Loop {
            id,
            texture,
            read,
            format,
            size,
            loop_id,
        } => json!({
            "id": id,
            "kind": "loop",
            "texture": texture,
            "read": read.id(),
            "format": format.id(),
            "size": size_json(size),
            "loop": loop_id,
        }),
        ResourceDecl::Empty { id } => json!({ "id": id, "kind": "empty" }),
        ResourceDecl::Tracked {
            id,
            tracker,
            person,
            set,
            length,
        } => json!({
            "id": id,
            "kind": "tracked",
            "tracker": tracker,
            "person": person,
            "set": set.key(),
            "length": frame_arg_json(length),
        }),
        ResourceDecl::Buffer {
            id,
            element,
            length,
        } => json!({
            "id": id,
            "kind": "buffer",
            "element": element.ty().id(),
            "length": frame_arg_json(length),
        }),
        ResourceDecl::StateBuffer {
            id,
            buffer,
            read,
            element,
            length,
            simulation,
        } => json!({
            "id": id,
            "kind": "state-buffer",
            "buffer": buffer,
            "read": state_read_id(*read),
            "element": element.ty().id(),
            "length": frame_arg_json(length),
            "simulation": simulation,
        }),
        ResourceDecl::LoopBuffer {
            id,
            buffer,
            read,
            element,
            loop_id,
        } => json!({
            "id": id,
            "kind": "loop-buffer",
            "buffer": buffer,
            "read": read.id(),
            "element": element.ty().id(),
            "loop": loop_id,
        }),
    }
}

fn state_read_id(read: StateRead) -> &'static str {
    read.id()
}

fn plan_node_json(node: &PlanNode) -> Value {
    match node {
        PlanNode::Pass(pass) => pass_json(pass),
        PlanNode::Loop(decl) => loop_json(decl),
        PlanNode::Copy(copy) => copy_json(copy),
    }
}

fn copy_json(copy: &CopyDecl) -> Value {
    let mut object = json!({
        "id": copy.id,
        "kind": "copy",
        "source": copy.source,
        "target": copy.target,
    });
    if let Some((previous, skip)) = &copy.keep {
        object["keep"] = json!({ "buffer": previous, "skip": frame_arg_json(skip) });
    }
    if let Some(simulation) = &copy.simulation {
        let mut sim = json!({ "id": simulation.id });
        if let Some(stage) = simulation.stage {
            sim["stage"] = json!(stage_id(stage));
        }
        object["simulation"] = sim;
    }
    object
}

fn pass_json(pass: &PassDecl) -> Value {
    let (kind, program) = match &pass.program {
        PassProgram::Render(program) => ("render", program_json(program)),
        PassProgram::Compute(program) => ("compute", compute_program_json(program)),
    };
    let mut object = json!({
        "id": pass.id,
        "kind": kind,
        "program": program,
        "reads": pass.reads,
        "writes": pass.writes,
    });
    if let Some(simulation) = &pass.simulation {
        let mut sim = json!({ "id": simulation.id });
        if let Some(stage) = simulation.stage {
            sim["stage"] = json!(stage_id(stage));
        }
        object["simulation"] = sim;
    }
    object
}

fn stage_id(stage: SimulationStage) -> &'static str {
    stage.id()
}

/// A loop without its lists of nodes.
fn loop_head_json(decl: &LoopDecl) -> Value {
    let mut object = json!({
        "id": decl.id,
        "kind": "loop",
        "iterations": frame_arg_json(&decl.iterations),
        "max": decl.max,
        "items": decl.items.iter().map(loop_item_json).collect::<Vec<_>>(),
    });
    if !decl.buffers.is_empty() {
        object["buffers"] = decl
            .buffers
            .iter()
            .map(|b| {
                json!({
                    "id": b.id,
                    "buffer": b.buffer,
                    "element": b.element.ty().id(),
                    "length": frame_arg_json(&b.length),
                })
            })
            .collect();
    }
    object
}

fn loop_json(decl: &LoopDecl) -> Value {
    let mut object = loop_head_json(decl);
    for (key, list) in [
        ("start", &decl.start),
        ("body", &decl.body),
        ("next", &decl.next),
    ] {
        object[key] = list.iter().map(plan_node_json).collect();
    }
    object
}

fn loop_item_json(item: &LoopItem) -> Value {
    json!({
        "id": item.id,
        "texture": item.texture,
        "format": item.format.id(),
        "size": size_json(&item.size),
    })
}

fn frame_ref_json(reference: &FrameRef) -> Value {
    serde_json::to_value(reference).unwrap_or(Value::Null)
}

fn frame_arg_json(arg: &FrameArg) -> Value {
    match arg {
        FrameArg::Literal(n) => json!(n),
        FrameArg::Frame(reference) => json!({ "frame": frame_ref_json(reference) }),
    }
}

fn size_json(size: &TextureSize) -> Value {
    match size {
        TextureSize::Scale { scale, of } => json!({
            "kind": "scale",
            "scale": frame_arg_json(scale),
            "of": match of {
                SizeBase::Canvas => json!("canvas"),
                SizeBase::Resource(id) => json!({ "resource": id }),
            },
        }),
        TextureSize::Pixels { width, height } => json!({
            "kind": "pixels",
            "width": frame_arg_json(width),
            "height": frame_arg_json(height),
        }),
    }
}

fn source_json(source: &TextureSource) -> Value {
    match source {
        TextureSource::Media {
            id,
            asset,
            video,
            time,
        } => {
            let mut object = json!({ "id": id, "kind": "media", "asset": asset });
            if let Some(video) = video {
                object["video"] = serde_json::to_value(video).unwrap_or(Value::Null);
            }
            if let Some(time) = time {
                object["time"] = frame_arg_json(time);
            }
            object
        }
        TextureSource::Array {
            id,
            node,
            handle,
            length,
        } => json!({
            "id": id,
            "kind": "array",
            "node": node,
            "handle": handle,
            "length": length,
        }),
        TextureSource::Render {
            id,
            target,
            size,
            format,
            mips,
            draw,
        } => {
            let mut object = json!({
                "kind": "render",
                "id": id,
                "target": socket_json(target),
                "size": size_json(size),
                "format": format.id(),
            });
            if *mips {
                object["mips"] = json!(true);
            }
            if let Some(draw) = draw {
                let mut d = json!({
                    "path": draw.path,
                    "node": draw.node,
                    "run": draw.run.iter().map(render_item_json).collect::<Vec<_>>(),
                });
                if let Some(like) = &draw.like {
                    d["like"] = source_json(like);
                }
                object["draw"] = d;
            }
            object
        }
        TextureSource::State {
            id,
            texture,
            read,
            format,
            size,
            simulation,
        } => json!({
            "kind": "state",
            "id": id,
            "texture": texture,
            "read": read.id(),
            "format": format.id(),
            "size": size_json(size),
            "simulation": { "path": simulation.path, "zone": simulation.zone },
        }),
        TextureSource::Loop(item) => json!({
            "kind": "loop",
            "id": item.id,
            "texture": item.texture,
            "read": item.read.id(),
            "format": item.format.id(),
            "size": size_json(&item.size),
            "loop": { "path": item.loop_ref.path, "zone": item.loop_ref.zone },
        }),
        TextureSource::Compute {
            id,
            zone,
            item,
            format,
            size,
        } => json!({
            "kind": "compute",
            "id": id,
            "item": item,
            "format": format.id(),
            "size": size_json(size),
            "zone": { "path": zone.path, "zone": zone.zone },
        }),
        TextureSource::Empty => json!({ "kind": "empty", "id": "empty" }),
    }
}

fn socket_json(target: &crate::passes::SocketRef) -> Value {
    json!({ "path": target.path, "node": target.node, "handle": target.handle })
}

fn render_item_json(item: &RenderItemDraw) -> Value {
    json!({
        "id": item.id,
        "item": item.item,
        "type": wgsl_type_json(item.ty),
        "format": item.format.id(),
    })
}

fn wgsl_type_json(ty: WgslType) -> Value {
    serde_json::to_value(ty).unwrap_or(Value::Null)
}

fn scalar_name(scalar: UniformScalar) -> &'static str {
    match scalar {
        UniformScalar::F32 => "f32",
        UniformScalar::U32 => "u32",
        UniformScalar::I32 => "i32",
    }
}

fn field_json(field: &UniformField) -> Value {
    json!({
        "offset": field.offset,
        "scalar": scalar_name(field.scalar),
        "components": field.components,
    })
}

fn block_json(
    block: &UniformBlock,
    refs: Option<&std::collections::BTreeMap<String, FrameRef>>,
) -> Value {
    let fields: Map<String, Value> = block
        .fields
        .iter()
        .map(|(name, field)| {
            let mut value = field_json(field);
            if let Some(reference) = refs.and_then(|r| r.get(name)) {
                value["ref"] = frame_ref_json(reference);
            }
            (name.clone(), value)
        })
        .collect();
    json!({ "binding": block.binding, "size": block.size, "fields": fields })
}

/// A pass's program: its code, entries, blocks, textures and samplers.
pub fn program_json(program: &ShaderProgram) -> Value {
    let mut object = json!({
        "code": program.code,
        "vertexEntry": program.vertex_entry,
        "fragmentEntry": program.fragment_entry,
        "frame": block_json(&program.frame, None),
        "uniforms": block_json(&program.uniforms, None),
        "frameValues": block_json(&program.frame_values, Some(&program.frame_value_refs)),
        "textures": textures_json(&program.textures),
        "samplers": samplers_json(&program.samplers),
    });
    if let Some(targets) = &program.targets {
        object["targets"] = Value::Array(targets.iter().map(|t| wgsl_type_json(*t)).collect());
    }
    set_buffers(&mut object, &program.buffers);
    match &program.glsl {
        None => {}
        Some(Ok(glsl)) => object["glsl"] = glsl_json(glsl),
        Some(Err(error)) => object["glsl"] = json!({ "error": error }),
    }
    object
}

/// A compute pass's program: as `program_json`, with its entry, workgroup, storage textures and dispatch domain.
pub fn compute_program_json(program: &ComputeProgram) -> Value {
    let mut object = json!({
        "code": program.code,
        "entry": program.entry,
        "workgroupSize": program.workgroup_size,
        "frame": block_json(&program.frame, None),
        "uniforms": block_json(&program.uniforms, None),
        "frameValues": block_json(&program.frame_values, Some(&program.frame_value_refs)),
        "textures": textures_json(&program.textures),
        "samplers": samplers_json(&program.samplers),
        "storage": storage_json(&program.storage),
        "workgroupMemory": program.workgroup_memory,
        "domain": domain_json(&program.domain),
    });
    set_buffers(&mut object, &program.buffers);
    object
}

/// The written resource a dispatch covers, or the width and height it covers.
fn domain_json(domain: &ComputeDomain) -> Value {
    let texels = domain.texels_per_workgroup;
    match &domain.of {
        DomainSource::Resource(resource) => {
            json!({ "resource": resource, "texelsPerWorkgroup": texels })
        }
        DomainSource::Size(size) => {
            json!({ "size": size_json(size), "texelsPerWorkgroup": texels })
        }
    }
}

/// A program's buffer bindings, named only when it has some.
fn set_buffers(program: &mut Value, buffers: &[ProgramBuffer]) {
    if let Some(buffers) = buffers_json(buffers) {
        program["buffers"] = buffers;
    }
}

fn buffers_json(buffers: &[ProgramBuffer]) -> Option<Value> {
    if buffers.is_empty() {
        return None;
    }
    Some(
        buffers
            .iter()
            .map(|b| {
                json!({
                    "binding": b.binding,
                    "id": b.source.id(),
                    "element": b.source.element().ty().id(),
                    "write": b.access != BufferAccess::Read,
                })
            })
            .collect(),
    )
}

fn storage_json(storage: &[ProgramStorage]) -> Vec<Value> {
    storage
        .iter()
        .map(|s| {
            let mut stored = json!({ "binding": s.binding, "format": s.format.id() });
            if s.scattered {
                stored["scattered"] = json!(true);
            }
            stored
        })
        .collect()
}

fn textures_json(textures: &[ProgramTexture]) -> Vec<Value> {
    textures
        .iter()
        .map(|t| {
            let mut texture = json!({
                "binding": t.binding,
                "source": source_json(&t.source),
                "sampleType": sample_type_id(t.sample_type),
            });
            if let Some(levels) = &t.levels {
                texture["levels"] = json!(levels);
            }
            texture
        })
        .collect()
}

fn samplers_json(samplers: &[ProgramSampler]) -> Vec<Value> {
    samplers
        .iter()
        .map(|s| {
            json!({
                "binding": s.binding,
                "filter": s.filter.id(),
                "address": s.address.id(),
            })
        })
        .collect()
}

fn glsl_json(glsl: &GlslProgram) -> Value {
    json!({
        "vertexSource": glsl.vertex_source,
        "fragmentSource": glsl.fragment_source,
        "blocks": glsl
            .blocks
            .iter()
            .map(|b| json!({ "binding": b.binding, "name": b.name }))
            .collect::<Vec<_>>(),
        "samplers": glsl
            .samplers
            .iter()
            .map(|s| json!({ "name": s.name, "texture": s.texture, "sampler": s.sampler }))
            .collect::<Vec<_>>(),
    })
}

fn sample_type_id(sample_type: crate::passes::TextureSampleType) -> &'static str {
    use crate::passes::TextureSampleType as T;
    match sample_type {
        T::Float => "float",
        T::UnfilterableFloat => "unfilterable-float",
        T::Sint => "sint",
        T::Uint => "uint",
    }
}
