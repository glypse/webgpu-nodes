//! A pass's WGSL program translated to GLSL ES 3.00 for WebGL2, by naga's GLSL
//! backend. The runtime binds the result by the names reported here.

use naga::back::glsl::{Options, PipelineOptions, ReflectionInfo, Version, Writer};
use naga::proc::BoundsCheckPolicies;
use naga::valid::{Capabilities, ValidationFlags, Validator};
use naga::{AddressSpace, ShaderStage};

use super::program::ShaderProgram;

/// The GLSL ES version the programs are written for.
const GLSL_VERSION: Version = Version::Embedded {
    version: 300,
    is_webgl: true,
};

/// A program's GLSL, both stages, and the names the runtime binds them by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlslProgram {
    pub vertex_source: String,
    pub fragment_source: String,
    /// The GLSL interface block of each uniform block, by the WGSL binding it's at.
    pub blocks: Vec<GlslBlock>,
    /// The GLSL sampler of each texture (and, where the shader samples it, sampler) the fragment reads.
    pub samplers: Vec<GlslSampler>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlslBlock {
    pub binding: u32,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlslSampler {
    /// The uniform's name in the fragment source.
    pub name: String,
    /// The WGSL binding of the texture.
    pub texture: u32,
    /// The WGSL binding of the sampler it's combined with, if any.
    pub sampler: Option<u32>,
}

/// Translates `program`, or says why naga can't. A failure is for this program
/// only: the rest of the plan is unaffected.
pub fn translate(program: &ShaderProgram) -> Result<GlslProgram, String> {
    let module =
        naga::front::wgsl::parse_str(&program.code).map_err(|e| e.emit_to_string(&program.code))?;
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .map_err(|e| format!("{e:?}"))?;
    let options = Options {
        version: GLSL_VERSION,
        ..Options::default()
    };
    let (vertex_source, vertex) = write_stage(
        &module,
        &info,
        &options,
        ShaderStage::Vertex,
        &program.vertex_entry,
    )?;
    let (fragment_source, fragment) = write_stage(
        &module,
        &info,
        &options,
        ShaderStage::Fragment,
        &program.fragment_entry,
    )?;
    // The vertex stage reads nothing but built-ins; were that to change, its
    // blocks and samplers would need names of their own.
    if !vertex.uniforms.is_empty() || !vertex.texture_mapping.is_empty() {
        return Err("the vertex stage reads a uniform block or a texture".to_owned());
    }

    let mut blocks = Vec::new();
    for (handle, name) in &fragment.uniforms {
        let global = &module.global_variables[*handle];
        if global.space != AddressSpace::Uniform {
            return Err(format!("{name} is in an address space GLSL ES 3.00 lacks"));
        }
        let binding = binding_of(global.binding.as_ref(), name)?;
        blocks.push(GlslBlock {
            binding,
            name: name.clone(),
        });
    }
    blocks.sort_by_key(|b| b.binding);

    let mut samplers = Vec::new();
    for (name, mapping) in &fragment.texture_mapping {
        let texture = binding_of(
            module.global_variables[mapping.texture].binding.as_ref(),
            name,
        )?;
        let sampler = match mapping.sampler {
            Some(handle) => Some(binding_of(
                module.global_variables[handle].binding.as_ref(),
                name,
            )?),
            None => None,
        };
        samplers.push(GlslSampler {
            name: name.clone(),
            texture,
            sampler,
        });
    }
    samplers.sort_by(|a, b| (a.texture, &a.name).cmp(&(b.texture, &b.name)));

    Ok(GlslProgram {
        vertex_source,
        fragment_source,
        blocks,
        samplers,
    })
}

fn write_stage(
    module: &naga::Module,
    info: &naga::valid::ModuleInfo,
    options: &Options,
    stage: ShaderStage,
    entry_point: &str,
) -> Result<(String, ReflectionInfo), String> {
    let pipeline = PipelineOptions {
        shader_stage: stage,
        entry_point: entry_point.to_owned(),
        multiview: None,
    };
    let mut out = String::new();
    let reflection = Writer::new(
        &mut out,
        module,
        info,
        options,
        &pipeline,
        BoundsCheckPolicies::default(),
    )
    .and_then(|mut writer| writer.write())
    .map_err(|e| format!("{stage:?} stage: {e}"))?;
    Ok((out, reflection))
}

/// The binding of a resource in group 0, which is the only group programs use.
fn binding_of(binding: Option<&naga::ResourceBinding>, name: &str) -> Result<u32, String> {
    match binding {
        Some(b) if b.group == 0 => Ok(b.binding),
        _ => Err(format!("{name} isn't at group 0")),
    }
}
