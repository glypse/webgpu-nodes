use std::collections::{BTreeMap, BTreeSet};

use indexmap::IndexMap;

use super::glsl::{GlslProgram, translate};
use super::literals::UniformValue;
use crate::frame::FrameRef;
use crate::passes::{BufferSource, TextureFormat, TextureSampleType, TextureSize, TextureSource};
use crate::types::{SamplerAddress, SamplerFilter, WgslType};

/// What the generated code reads per draw: the frame's timing and the target's size and gamut.
pub const FRAME_VAR: &str = "runtime_frame";
/// The frame field telling whether the target is Display P3 (1) rather than sRGB (0).
pub const DISPLAY_P3_FIELD: &str = "display_p3";
/// The frame field holding the seconds since the previous step of the
/// simulation a pass computes, 0 on its first.
pub const SIMULATION_DELTA_FIELD: &str = "simulation_delta";
/// The struct a fragment drawing several textures returns, a field per colour attachment.
pub const TARGETS_STRUCT: &str = "RuntimeTargets";
/// The struct holding the frame values pixel computations read (see `FrameValueUse`).
pub const FRAME_VALUES_VAR: &str = "runtime_frame_values";
/// The struct holding the values of uniform inputs.
pub const UNIFORMS_VAR: &str = "runtime_uniforms";
/// Per-fragment values readable from any function, unlike `frag()`'s own parameters.
pub const FRAGMENT_VAR: &str = "runtime_fragment";
/// The invocation a compute entry point sets: its place in the dispatch (see the Invocation node).
pub const RUNTIME_INVOCATION_VAR: &str = "runtime_invocation";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UniformScalar {
    F32,
    U32,
    I32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UniformField {
    /// Byte offset in the block.
    pub offset: u32,
    pub scalar: UniformScalar,
    pub components: u32,
}

/// A uniform buffer bound at `@group(0) @binding(binding)`, laid out by WGSL's rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UniformBlock {
    pub binding: u32,
    /// Byte size, a multiple of 16.
    pub size: u32,
    /// Fields in declaration order, by name.
    pub fields: IndexMap<String, UniformField>,
}

/// A frame value a shader reads: the field of its block, and the value of the plan's frame program written there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameValueUse {
    pub name: String,
    pub reference: FrameRef,
    pub scalar: UniformScalar,
    pub components: u32,
}

/// A complete WGSL module drawing the graph over a fullscreen triangle, and
/// the buffers it reads. The fragment entry returns a linear, straight-alpha
/// colour.
#[derive(Clone, Debug, PartialEq)]
pub struct ShaderProgram {
    pub code: String,
    pub vertex_entry: String,
    pub fragment_entry: String,
    /// The frame block, written by the runtime on each draw: fields named
    /// after `FRAME_FIELDS`.
    pub frame: UniformBlock,
    /// Fields named after the uniforms the shader reads.
    pub uniforms: UniformBlock,
    /// Frame values hoisted out of the pixel computation, written by the runtime before each pass.
    pub frame_values: UniformBlock,
    /// The value of the plan's frame program each field of `frame_values` is written from.
    pub frame_value_refs: BTreeMap<String, FrameRef>,
    /// The textures it reads at `@group(0) @binding(binding)`: linear,
    /// straight-alpha float images, or state items' values.
    pub textures: Vec<ProgramTexture>,
    pub samplers: Vec<ProgramSampler>,
    /// The buffers it reads, bound after the samplers.
    pub buffers: Vec<ProgramBuffer>,
    /// The types of the colour attachments it draws into, by location; a colour without.
    pub targets: Option<Vec<WgslType>>,
    /// Whether the one colour it draws is the texel of its one texture at the pixel, unchanged
    /// (see `ShaderSource::copies_texture`); the texture may differ in size or format from the target.
    pub copies_texture: bool,
    /// Its GLSL ES 3.00 translation, when the plan asks for one; an error says why there isn't one.
    /// GLSL ES 3.00 has no storage buffers, so a program that reads one has no translation.
    pub glsl: Option<Result<GlslProgram, String>>,
}

/// A texture a program reads, and what it is.
#[derive(Clone, Debug, PartialEq)]
pub struct ProgramTexture {
    pub binding: u32,
    pub source: TextureSource,
    pub sample_type: TextureSampleType,
    /// The frame field holding the texture's mip level count, when the shader reads it.
    pub levels: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProgramSampler {
    pub binding: u32,
    pub filter: SamplerFilter,
    pub address: SamplerAddress,
}

/// A storage texture a compute program writes, at `@group(0) @binding(binding)`.
#[derive(Clone, Debug, PartialEq)]
pub struct ProgramStorage {
    pub binding: u32,
    pub format: TextureFormat,
    /// Written at positions the program computes, so it's cleared before the dispatch
    /// and an invocation doesn't write only its own texel.
    pub scattered: bool,
}

/// How a program uses a buffer it binds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferAccess {
    Read,
    /// Written by the dispatch, which starts from every four-byte word set to
    /// `fill`; `atomic` writes combine with what is there.
    Write {
        atomic: bool,
        fill: u32,
    },
}

/// A buffer a program declares, named `name` in its code.
#[derive(Clone, Debug, PartialEq)]
pub struct BufferBinding {
    pub name: String,
    pub source: BufferSource,
    pub access: BufferAccess,
}

/// The name of a program's buffer binding `index`.
pub(super) fn buffer_name(index: usize) -> String {
    format!("runtime_buffer_{index}")
}

/// A buffer a program binds at `@group(0) @binding(binding)`, as an array of
/// its source's element.
#[derive(Clone, Debug, PartialEq)]
pub struct ProgramBuffer {
    pub binding: u32,
    pub source: BufferSource,
    pub access: BufferAccess,
}

/// The texels a compute program's dispatch covers, in workgroups of
/// `texels_per_workgroup`.
#[derive(Clone, Debug, PartialEq)]
pub struct ComputeDomain {
    pub of: DomainSource,
    pub texels_per_workgroup: [u32; 2],
}

/// What a dispatch's size is.
#[derive(Clone, Debug, PartialEq)]
pub enum DomainSource {
    /// That of a texture it writes.
    Resource(String),
    Size(TextureSize),
}

/// A complete WGSL module running one compute entry point, and the buffers it
/// reads. Its invocations write the texels of `storage` (and only those in the domain).
#[derive(Clone, Debug, PartialEq)]
pub struct ComputeProgram {
    pub code: String,
    pub entry: String,
    pub workgroup_size: [u32; 2],
    pub frame: UniformBlock,
    pub uniforms: UniformBlock,
    pub frame_values: UniformBlock,
    pub frame_value_refs: BTreeMap<String, FrameRef>,
    pub textures: Vec<ProgramTexture>,
    pub samplers: Vec<ProgramSampler>,
    pub storage: Vec<ProgramStorage>,
    /// The buffers it reads and writes, bound after the storage textures.
    pub buffers: Vec<ProgramBuffer>,
    /// The bytes of workgroup memory the shader declares.
    pub workgroup_memory: u32,
    pub domain: ComputeDomain,
}

/// A pass's program: a render program drawing the fragment output, or a compute
/// program dispatched over a texture's texels.
#[derive(Clone, Debug, PartialEq)]
pub enum PassProgram {
    Render(ShaderProgram),
    Compute(ComputeProgram),
}

impl PassProgram {
    pub fn code(&self) -> &str {
        match self {
            Self::Render(p) => &p.code,
            Self::Compute(p) => &p.code,
        }
    }

    pub fn render(&self) -> Option<&ShaderProgram> {
        match self {
            Self::Render(p) => Some(p),
            Self::Compute(_) => None,
        }
    }

    pub fn compute(&self) -> Option<&ComputeProgram> {
        match self {
            Self::Compute(p) => Some(p),
            Self::Render(_) => None,
        }
    }

    pub fn frame(&self) -> &UniformBlock {
        match self {
            Self::Render(p) => &p.frame,
            Self::Compute(p) => &p.frame,
        }
    }

    pub fn uniforms(&self) -> &UniformBlock {
        match self {
            Self::Render(p) => &p.uniforms,
            Self::Compute(p) => &p.uniforms,
        }
    }

    pub fn frame_values(&self) -> &UniformBlock {
        match self {
            Self::Render(p) => &p.frame_values,
            Self::Compute(p) => &p.frame_values,
        }
    }

    pub fn frame_value_refs(&self) -> &BTreeMap<String, FrameRef> {
        match self {
            Self::Render(p) => &p.frame_value_refs,
            Self::Compute(p) => &p.frame_value_refs,
        }
    }

    pub fn textures(&self) -> &[ProgramTexture] {
        match self {
            Self::Render(p) => &p.textures,
            Self::Compute(p) => &p.textures,
        }
    }

    pub fn buffers(&self) -> &[ProgramBuffer] {
        match self {
            Self::Render(p) => &p.buffers,
            Self::Compute(p) => &p.buffers,
        }
    }

    pub fn samplers(&self) -> &[ProgramSampler] {
        match self {
            Self::Render(p) => &p.samplers,
            Self::Compute(p) => &p.samplers,
        }
    }
}

/// The name of the storage texture variable at `index` in a compute program's storage list.
pub fn storage_texture_name(index: usize) -> String {
    format!("runtime_storage_{index}")
}

pub const COMPUTE_ENTRY: &str = "runtime_compute_main";

/// A module-scope `texture_2d` of a generated fragment, and the image it reads.
#[derive(Clone, Debug, PartialEq)]
pub struct TextureBinding {
    pub name: String,
    pub source: TextureSource,
    /// Whether the shader reads its mip level count, from `texture_levels_field`.
    pub levels: bool,
    /// The sampler this binding is sampled with. A texture sampled with several
    /// filters or addresses has a binding each, as a combined sampler (GLSL's
    /// `sampler2D`) holds one sampler.
    pub sampler: Option<(SamplerFilter, SamplerAddress)>,
}

/// The frame field holding the mip level count of the texture module variable `texture`.
pub fn texture_levels_field(texture: &str) -> String {
    format!("{texture}_levels")
}

/// A module-scope `sampler` of a generated fragment.
#[derive(Clone, Debug, PartialEq)]
pub struct SamplerBinding {
    pub name: String,
    pub filter: SamplerFilter,
    pub address: SamplerAddress,
}

/// What a fragment reads besides the frame and uniform blocks, and draws into.
#[derive(Clone, Debug)]
pub struct ProgramParts<'a> {
    /// The names of the uniforms `build_program` is given.
    pub names: &'a super::UniformNames,
    pub textures: &'a [TextureBinding],
    pub samplers: &'a [SamplerBinding],
    pub buffers: &'a [BufferBinding],
    pub targets: Option<&'a [WgslType]>,
    pub frame_values: &'a [FrameValueUse],
    /// Whether to translate the program to GLSL ES 3.00 as well.
    pub glsl: bool,
    /// Whether the program only copies its texture (see `ShaderSource::copies_texture`).
    pub copies_texture: bool,
}

/// A frame field: its name, scalar type and component count.
#[derive(Clone, Copy, Debug)]
pub struct FieldDecl {
    pub name: &'static str,
    pub scalar: UniformScalar,
    pub components: u32,
}

pub const FRAME_FIELDS: [FieldDecl; 6] = [
    FieldDecl {
        name: "time",
        scalar: UniformScalar::F32,
        components: 1,
    },
    FieldDecl {
        name: "delta",
        scalar: UniformScalar::F32,
        components: 1,
    },
    FieldDecl {
        name: "resolution",
        scalar: UniformScalar::F32,
        components: 2,
    },
    FieldDecl {
        name: "frame",
        scalar: UniformScalar::U32,
        components: 1,
    },
    FieldDecl {
        name: DISPLAY_P3_FIELD,
        scalar: UniformScalar::U32,
        components: 1,
    },
    FieldDecl {
        name: SIMULATION_DELTA_FIELD,
        scalar: UniformScalar::F32,
        components: 1,
    },
];

/// Textures and samplers are bound after the frame, uniform and frame value blocks.
const FIRST_RESOURCE_BINDING: u32 = 3;

/// The fields of the struct variable `name` that `code` reads, or `None` when it uses the
/// variable other than by a field.
pub(super) fn read_fields<'a>(code: &'a str, name: &str) -> Option<BTreeSet<&'a str>> {
    let identifier = |c: char| c.is_alphanumeric() || c == '_';
    let mut fields = BTreeSet::new();
    for (at, _) in code.match_indices(name) {
        let rest = &code[at + name.len()..];
        if code[..at].ends_with(identifier) || rest.starts_with(identifier) {
            continue;
        }
        // Its declaration.
        if rest.trim_start().starts_with(':') {
            continue;
        }
        let field = rest.trim_start().strip_prefix('.')?.trim_start();
        let end = field.find(|c| !identifier(c)).unwrap_or(field.len());
        fields.insert(&field[..end]);
    }
    Some(fields)
}

struct Decl {
    name: String,
    scalar: UniformScalar,
    components: u32,
}

fn wgsl_type(d: &Decl) -> String {
    if d.components == 1 {
        return scalar_name(d.scalar).to_owned();
    }
    let suffix = match d.scalar {
        UniformScalar::F32 => 'f',
        UniformScalar::U32 => 'u',
        UniformScalar::I32 => 'i',
    };
    format!("vec{}{suffix}", d.components)
}

fn scalar_name(s: UniformScalar) -> &'static str {
    match s {
        UniformScalar::F32 => "f32",
        UniformScalar::U32 => "u32",
        UniformScalar::I32 => "i32",
    }
}

/// Offsets per WGSL's uniform layout: vec2 aligns to 8 bytes, vec3 and vec4 to 16.
fn layout(binding: u32, decls: &[Decl]) -> UniformBlock {
    let mut fields = IndexMap::new();
    let mut offset = 0u32;
    for d in decls {
        let align = match d.components {
            1 => 4,
            2 => 8,
            _ => 16,
        };
        offset = offset.div_ceil(align) * align;
        fields.insert(
            d.name.clone(),
            UniformField {
                offset,
                scalar: d.scalar,
                components: d.components,
            },
        );
        offset += d.components * 4;
    }
    UniformBlock {
        binding,
        size: (offset.div_ceil(16) * 16).max(16),
        fields,
    }
}

fn struct_source(name: &str, decls: &[Decl]) -> String {
    let fields: Vec<String> = decls
        .iter()
        .map(|d| format!("\t{}: {},", d.name, wgsl_type(d)))
        .collect();
    format!("struct {name} {{\n{}\n}};", fields.join("\n"))
}

/// The blocks and resources every program declares, in binding order.
struct Blocks {
    buffers: Vec<ProgramBuffer>,
    frame: UniformBlock,
    uniforms: UniformBlock,
    frame_values: UniformBlock,
    textures: Vec<ProgramTexture>,
    samplers: Vec<ProgramSampler>,
    storage: Vec<ProgramStorage>,
    frame_struct: String,
    uniform_struct: String,
    values_struct: String,
    /// The `@group(0)` declarations: the three blocks, then the textures,
    /// samplers and storage textures.
    bindings: String,
}

fn blocks(
    uniforms: &[(super::UniformId, UniformValue)],
    names: &super::UniformNames,
    frame_values: &[FrameValueUse],
    texture_decls: &[TextureBinding],
    sampler_decls: &[SamplerBinding],
    storage: &[TextureFormat],
    buffer_decls: &[BufferBinding],
) -> Blocks {
    let mut uniform_decls: Vec<Decl> = uniforms
        .iter()
        .map(|(id, value)| Decl {
            name: names.name(*id).to_string(),
            scalar: value.scalar,
            components: value.components() as u32,
        })
        .collect();
    // A struct can't be empty: this stands in when the graph has no uniforms.
    if uniform_decls.is_empty() {
        uniform_decls.push(Decl {
            name: "unused".to_owned(),
            scalar: UniformScalar::F32,
            components: 4,
        });
    }
    let mut value_decls: Vec<Decl> = frame_values
        .iter()
        .map(|f| Decl {
            name: f.name.clone(),
            scalar: f.scalar,
            components: f.components,
        })
        .collect();
    // The block's fields are what the frame values are, not the struct's placeholder.
    let values_block = layout(2, &value_decls);
    if value_decls.is_empty() {
        value_decls.push(Decl {
            name: "unused".to_owned(),
            scalar: UniformScalar::F32,
            components: 4,
        });
    }
    let textures: Vec<ProgramTexture> = texture_decls
        .iter()
        .zip(FIRST_RESOURCE_BINDING..)
        .map(|(t, binding)| ProgramTexture {
            binding,
            source: t.source.clone(),
            sample_type: t.source.format().sample_type(),
            levels: t.levels.then(|| texture_levels_field(&t.name)),
        })
        .collect();
    let frame_decls: Vec<Decl> = FRAME_FIELDS
        .iter()
        .map(|f| Decl {
            name: f.name.to_owned(),
            scalar: f.scalar,
            components: f.components,
        })
        .chain(textures.iter().filter_map(|t| {
            t.levels.as_ref().map(|name| Decl {
                name: name.clone(),
                scalar: UniformScalar::U32,
                components: 1,
            })
        }))
        .collect();
    let frame = layout(0, &frame_decls);
    let uniform_block = layout(1, &uniform_decls);
    let first_sampler = FIRST_RESOURCE_BINDING + textures.len() as u32;
    let samplers: Vec<ProgramSampler> = sampler_decls
        .iter()
        .zip(first_sampler..)
        .map(|(s, binding)| ProgramSampler {
            binding,
            filter: s.filter,
            address: s.address,
        })
        .collect();
    let first_storage = first_sampler + samplers.len() as u32;
    let storage: Vec<ProgramStorage> = storage
        .iter()
        .zip(first_storage..)
        .map(|(&format, binding)| ProgramStorage {
            binding,
            format,
            scattered: false,
        })
        .collect();
    let mut bindings = format!(
        "@group(0) @binding({fb}) var<uniform> {FRAME_VAR}: RuntimeFrame;
@group(0) @binding({ub}) var<uniform> {UNIFORMS_VAR}: RuntimeUniforms;
@group(0) @binding({vb}) var<uniform> {FRAME_VALUES_VAR}: RuntimeFrameValues;
",
        fb = frame.binding,
        ub = uniform_block.binding,
        vb = values_block.binding,
    );
    for (t, decl) in textures.iter().zip(texture_decls) {
        bindings.push_str(&format!(
            "@group(0) @binding({}) var {}: texture_2d<{}>;\n",
            t.binding,
            decl.name,
            t.sample_type.texel_scalar()
        ));
    }
    for (s, decl) in samplers.iter().zip(sampler_decls) {
        bindings.push_str(&format!(
            "@group(0) @binding({}) var {}: sampler;\n",
            s.binding, decl.name
        ));
    }
    for (index, s) in storage.iter().enumerate() {
        bindings.push_str(&format!(
            "@group(0) @binding({}) var {}: texture_storage_2d<{}, write>;\n",
            s.binding,
            storage_texture_name(index),
            s.format.id()
        ));
    }
    let first_buffer = first_storage + storage.len() as u32;
    let buffers: Vec<ProgramBuffer> = buffer_decls
        .iter()
        .zip(first_buffer..)
        .map(|(b, binding)| ProgramBuffer {
            binding,
            source: b.source.clone(),
            access: b.access,
        })
        .collect();
    for (b, decl) in buffers.iter().zip(buffer_decls) {
        let element = b.source.element().ty();
        let (access, element) = match b.access {
            BufferAccess::Read => ("read", element.wgsl_name()),
            BufferAccess::Write { atomic: true, .. } => {
                ("read_write", format!("atomic<{}>", element.wgsl_name()))
            }
            BufferAccess::Write { .. } => ("read_write", element.wgsl_name()),
        };
        bindings.push_str(&format!(
            "@group(0) @binding({}) var<storage, {access}> {}: array<{element}>;\n",
            b.binding, decl.name
        ));
    }
    Blocks {
        buffers,
        frame,
        uniforms: uniform_block,
        frame_values: values_block,
        textures,
        samplers,
        storage,
        frame_struct: struct_source("RuntimeFrame", &frame_decls),
        uniform_struct: struct_source("RuntimeUniforms", &uniform_decls),
        values_struct: struct_source("RuntimeFrameValues", &value_decls),
        bindings,
    }
}

/// Wrap a fragment from `generate_shader_with` (which defines `frag`) into a full program.
pub fn build_program(
    fragment: &str,
    uniforms: &[(super::UniformId, UniformValue)],
    parts: &ProgramParts<'_>,
) -> ShaderProgram {
    let Blocks {
        frame,
        uniforms: uniform_block,
        frame_values: values_block,
        textures,
        samplers,
        buffers,
        frame_struct,
        uniform_struct,
        values_struct,
        bindings,
        ..
    } = blocks(
        uniforms,
        parts.names,
        parts.frame_values,
        parts.textures,
        parts.samplers,
        &[],
        parts.buffers,
    );
    let (output, targets_struct) = match parts.targets {
        Some(targets) => {
            let fields: Vec<String> = targets
                .iter()
                .enumerate()
                .map(|(i, t)| format!("\t@location({i}) t{i}: {},", t.wgsl_name()))
                .collect();
            (
                TARGETS_STRUCT.to_owned(),
                format!("struct {TARGETS_STRUCT} {{\n{}\n}};\n", fields.join("\n")),
            )
        }
        None => ("@location(0) vec4f".to_owned(), String::new()),
    };
    // uv's origin is the bottom-left corner, y pointing up.
    let code = format!(
        "{targets_struct}{frame_struct}
{uniform_struct}
{values_struct}
struct RuntimeFragment {{
	uv: vec2f,
	position: vec2f,
}};
{bindings}var<private> {FRAGMENT_VAR}: RuntimeFragment;

{fragment}

struct RuntimeVarying {{
	@builtin(position) position: vec4f,
	@location(0) uv: vec2f,
}};

@vertex
fn runtime_vertex(@builtin(vertex_index) index: u32) -> RuntimeVarying {{
	let corner = vec2f(f32(index & 1u) * 4.0 - 1.0, f32(index >> 1u) * 4.0 - 1.0);
	return RuntimeVarying(vec4f(corner, 0.0, 1.0), (corner + 1.0) * 0.5);
}}

@fragment
fn runtime_fragment_main(in: RuntimeVarying) -> {output} {{
	{FRAGMENT_VAR}.uv = in.uv;
	{FRAGMENT_VAR}.position = in.position.xy;
	return frag(in.uv);
}}
",
    );
    let mut program = ShaderProgram {
        code,
        vertex_entry: "runtime_vertex".to_owned(),
        fragment_entry: "runtime_fragment_main".to_owned(),
        frame,
        uniforms: uniform_block,
        frame_values: values_block,
        frame_value_refs: parts
            .frame_values
            .iter()
            .map(|f| (f.name.clone(), f.reference.clone()))
            .collect(),
        textures,
        samplers,
        buffers,
        targets: parts.targets.map(<[WgslType]>::to_vec),
        copies_texture: parts.copies_texture,
        glsl: None,
    };
    if parts.glsl && program.buffers.is_empty() {
        program.glsl = Some(translate(&program));
    }
    program
}

/// What a compute program's entry point is made from: its body, which
/// writes the storage textures, and the generated fragment code it may call.
pub struct ComputeParts<'a> {
    /// The generated module code of the zone's nodes, declaring `frag` when `targets` is set.
    pub fragment: &'a str,
    /// The types `frag` returns, as a struct `RuntimeTargets` of plain fields.
    pub targets: Option<&'a [WgslType]>,
    pub body: &'a str,
    pub workgroup_size: [u32; 2],
    pub uniforms: &'a [(super::UniformId, UniformValue)],
    pub names: &'a super::UniformNames,
    pub frame_values: &'a [FrameValueUse],
    pub textures: &'a [TextureBinding],
    pub samplers: &'a [SamplerBinding],
    pub storage: &'a [TextureFormat],
    pub buffers: &'a [BufferBinding],
    pub workgroup_memory: u32,
    pub domain: ComputeDomain,
}

/// Wrap a compute entry's body into a full program, sharing the blocks and
/// resources declarations with `build_program`. The entry takes every builtin
/// a body may read; `runtime_fragment` and `runtime_invocation` are set by the body.
pub fn build_compute_program(parts: &ComputeParts<'_>) -> ComputeProgram {
    let Blocks {
        frame,
        uniforms,
        frame_values,
        textures,
        samplers,
        storage,
        buffers,
        frame_struct,
        uniform_struct,
        values_struct,
        bindings,
    } = blocks(
        parts.uniforms,
        parts.names,
        parts.frame_values,
        parts.textures,
        parts.samplers,
        parts.storage,
        parts.buffers,
    );
    let [x, y] = parts.workgroup_size;
    let targets_struct = match parts.targets {
        Some(targets) => {
            let fields: Vec<String> = targets
                .iter()
                .enumerate()
                .map(|(i, t)| format!("\tt{i}: {},", t.wgsl_name()))
                .collect();
            format!("struct {TARGETS_STRUCT} {{\n{}\n}};\n", fields.join("\n"))
        }
        None => String::new(),
    };
    let code = format!(
        "{frame_struct}
{uniform_struct}
{values_struct}
{bindings}struct RuntimeFragment {{
	uv: vec2f,
	position: vec2f,
}};
var<private> {FRAGMENT_VAR}: RuntimeFragment;
struct RuntimeInvocation {{
	local: vec2u,
	workgroup: vec2u,
	local_index: u32,
	workgroup_size: vec2u,
}};
var<private> {RUNTIME_INVOCATION_VAR}: RuntimeInvocation;
{targets_struct}
{fragment}

@compute @workgroup_size({x}, {y}, 1)
fn {COMPUTE_ENTRY}(@builtin(global_invocation_id) gid: vec3u, @builtin(local_invocation_id) lid: vec3u, @builtin(workgroup_id) wid: vec3u, @builtin(local_invocation_index) lindex: u32) {{
{body}
}}
",
        fragment = parts.fragment,
        body = parts.body,
    );
    ComputeProgram {
        code,
        entry: COMPUTE_ENTRY.to_owned(),
        workgroup_size: parts.workgroup_size,
        frame,
        uniforms,
        frame_values,
        frame_value_refs: parts
            .frame_values
            .iter()
            .map(|f| (f.name.clone(), f.reference.clone()))
            .collect(),
        textures,
        samplers,
        storage,
        buffers,
        workgroup_memory: parts.workgroup_memory,
        domain: parts.domain.clone(),
    }
}
