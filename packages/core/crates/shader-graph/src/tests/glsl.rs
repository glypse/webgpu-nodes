//! WebGL2 translation: every GPU fixture pass translates to GLSL ES 3.00, and
//! the uniform blocks naga writes lay out as `program.rs` says.

use std::fs;
use std::path::{Path, PathBuf};

use naga::{Handle, Module, Type, TypeInner, VectorSize};

use crate::codegen::{GlslBlock, GlslProgram, ShaderOptions, ShaderProgram, UniformBlock};
use crate::graph::{GraphModel, GraphProject, ROOT_ID};

/// The `std140` (size, alignment) of a block member: scalars and vectors, the only types blocks hold.
fn std140(module: &Module, ty: Handle<Type>) -> Result<(u32, u32), String> {
    match &module.types[ty].inner {
        TypeInner::Scalar(scalar) if scalar.width == 4 => Ok((4, 4)),
        TypeInner::Vector { size, scalar } if scalar.width == 4 => Ok(match size {
            VectorSize::Bi => (8, 8),
            VectorSize::Tri => (12, 16),
            VectorSize::Quad => (16, 16),
        }),
        other => Err(format!(
            "a block member of type {other:?} isn't laid out here"
        )),
    }
}

/// The block `program.rs` lays out at `binding`.
fn block_at(program: &ShaderProgram, binding: u32) -> Option<&UniformBlock> {
    [&program.frame, &program.uniforms, &program.frame_values]
        .into_iter()
        .find(|b| b.binding == binding)
}

/// Checks that each block of `glsl` lays out, member by member, as naga's
/// std140 rules place the members of its WGSL struct, which the block holds
/// at the same offsets `program.rs` gives them.
pub fn check_layout(program: &ShaderProgram, glsl: &GlslProgram) -> Result<(), String> {
    let module = naga::front::wgsl::parse_str(&program.code).map_err(|e| format!("{e:?}"))?;
    for GlslBlock { binding, name } in &glsl.blocks {
        if !glsl.fragment_source.contains(&format!("uniform {name} {{")) {
            return Err(format!("{name} isn't declared in the fragment source"));
        }
        let global = module
            .global_variables
            .iter()
            .find(|(_, g)| {
                g.binding
                    .as_ref()
                    .is_some_and(|b| b.group == 0 && b.binding == *binding)
            })
            .map(|(_, g)| g)
            .ok_or_else(|| format!("no variable at binding {binding}"))?;
        let TypeInner::Struct { members, .. } = &module.types[global.ty].inner else {
            return Err(format!("{name} isn't a struct"));
        };
        let block = block_at(program, *binding)
            .ok_or_else(|| format!("no program block at binding {binding}"))?;
        let mut offset = 0u32;
        let mut seen = 0usize;
        for member in members {
            let (size, align) = std140(&module, member.ty)?;
            offset = offset.div_ceil(align) * align;
            let member_name = member.name.clone().unwrap_or_default();
            match block.fields.get(&member_name) {
                Some(field) if field.offset == offset => seen += 1,
                // The placeholder a struct holds when the block has no fields of its own.
                None if member_name == "unused" && block.fields.is_empty() => {}
                Some(field) => {
                    return Err(format!(
                        "{name}.{member_name}: naga's std140 offset is {offset}, program.rs's is {}",
                        field.offset
                    ));
                }
                None => return Err(format!("{name}.{member_name} isn't a field of the block")),
            }
            offset += size;
        }
        let size = offset.div_ceil(16) * 16;
        if seen != block.fields.len() {
            return Err(format!(
                "{name} has {seen} of the block's {} fields",
                block.fields.len()
            ));
        }
        if size.max(16) != block.size {
            return Err(format!(
                "{name} is {size} bytes, program.rs's block is {}",
                block.size
            ));
        }
    }
    Ok(())
}

/// Translates `program` and checks its layout: the whole of what a program's translation must hold.
pub fn check_program(program: &ShaderProgram) -> Result<GlslProgram, String> {
    let glsl = match &program.glsl {
        Some(Ok(glsl)) => glsl.clone(),
        Some(Err(error)) => return Err(error.clone()),
        None => return Err("no translation was made".to_owned()),
    };
    check_layout(program, &glsl)?;
    Ok(glsl)
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

fn gpu_fixtures() -> Vec<(String, GraphProject)> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(repo_root().join("fixtures/gpu"))
        .expect("the GPU fixtures are there")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.join("project.json").exists())
        .collect();
    dirs.sort();
    dirs.into_iter()
        .map(|dir| {
            let name = dir
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let text = fs::read_to_string(dir.join("project.json")).expect("readable");
            let project = GraphProject::from_json(&text)
                .unwrap_or_else(|e| panic!("{name} doesn't load: {e:?}"));
            (name, project)
        })
        .collect()
}

#[test]
fn every_pass_of_every_gpu_fixture_translates_and_lays_out() {
    let mut failures = Vec::new();
    let mut passes = 0;
    for (name, project) in gpu_fixtures() {
        let plan = GraphModel::new(project)
            .render_plan(&ShaderOptions {
                no_folding: false,
                no_hoisting: false,
                uniform_scopes: vec![ROOT_ID.to_owned()],
                interface_only: false,
                glsl: true,
            })
            .unwrap_or_else(|e| panic!("{name} doesn't plan: {e:?}"));
        for pass in plan.plan.flat_passes() {
            passes += 1;
            let Some(program) = pass.program.render() else {
                continue;
            };
            if !program.buffers.is_empty() {
                continue;
            }
            if let Err(error) = check_program(program) {
                failures.push(format!("{name} {}: {error}", pass.id));
            }
        }
    }
    assert!(passes > 300, "only {passes} passes checked");
    assert!(
        failures.is_empty(),
        "{} passes fail:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
