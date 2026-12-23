//! `project.bin`, the file an export writes, read into what the renderer compiles:
//! the player's plan and frame program, each pass's shader, and the asset files.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;

use player_core::player::Player;
use player_plan::file::{File, META, PLAN, RENDER};
use serde_json::Value;

use crate::error::Error;
use crate::plan::PlanInput;
use crate::shader::PassShader;

/// The tag `project.bin` wears when its bytes after it are deflated.
const COMPRESSED: &[u8; 4] = b"WGNZ";

/// The most a project file inflates to. Its sections are addressed by 32-bit offsets and
/// lengths, so no valid file is larger; the cap stops a small file that inflates without end.
const MAX_INFLATED_BYTES: u64 = u32::MAX as u64;

/// Inflates `bytes` to at most `limit` bytes.
fn inflate(bytes: &[u8], limit: u64) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    flate2::read::DeflateDecoder::new(bytes)
        .take(limit + 1)
        .read_to_end(&mut out)
        .map_err(|e| Error::Project(format!("the file doesn't inflate: {e}")))?;
    if out.len() as u64 > limit {
        return Err(Error::Project(format!(
            "the file inflates to more than {limit} bytes"
        )));
    }
    Ok(out)
}

/// A project file, read but not yet loaded into a player.
pub struct Project {
    pub plan: player_plan::Plan,
    pub program: frame_ir::Program,
    /// Each pass's shader, in pass order.
    pub shaders: Vec<PassShader>,
    /// Each asset's file, by asset id, relative to the project file.
    pub assets: BTreeMap<String, String>,
    pub fps: f64,
    /// Whether the export's colour space is Display P3 (`"display-p3"`), else sRGB.
    pub display_p3: bool,
}

impl Project {
    /// Reads a project file's bytes, inflating them when they are compressed.
    pub fn read(bytes: &[u8]) -> Result<Self, Error> {
        let inflated;
        let bytes = if bytes.starts_with(COMPRESSED) {
            inflated = inflate(&bytes[COMPRESSED.len()..], MAX_INFLATED_BYTES)?;
            inflated.as_slice()
        } else {
            bytes
        };
        let file = File::read(bytes).map_err(|e| Error::Project(format!("{e:?}")))?;
        let section = |tag| {
            file.section(tag).ok_or_else(|| {
                Error::Project(format!("no \"{}\" section", String::from_utf8_lossy(&tag)))
            })
        };
        let (plan, program): (player_plan::Plan, frame_ir::Program) =
            postcard::from_bytes(section(PLAN)?)
                .map_err(|e| Error::Project(format!("the plan doesn't decode: {e}")))?;
        let render: Value = serde_json::from_slice(section(RENDER)?)
            .map_err(|e| Error::Project(format!("the render plan isn't JSON: {e}")))?;
        let meta: Value = serde_json::from_slice(section(META)?)
            .map_err(|e| Error::Project(format!("the metadata isn't JSON: {e}")))?;
        let shaders = shaders_from_render(&render)?;
        let assets = meta
            .get("assets")
            .and_then(Value::as_object)
            .map(|map| {
                map.iter()
                    .filter_map(|(id, path)| Some((id.clone(), path.as_str()?.to_owned())))
                    .collect()
            })
            .unwrap_or_default();
        let fps = meta
            .pointer("/timing/fps")
            .and_then(Value::as_f64)
            .unwrap_or(60.0);
        let display_p3 = meta.get("colorSpace").and_then(Value::as_str) == Some("display-p3");
        Ok(Self {
            plan,
            program,
            shaders,
            assets,
            fps,
            display_p3,
        })
    }

    /// The plan input for this project, with `media` the bytes of each asset file by id.
    pub fn plan_input(self, media: HashMap<String, Vec<u8>>) -> Result<PlanInput, Error> {
        let player = Player::load(self.plan, self.program)
            .map_err(|code| Error::Plan(format!("the player can't load the plan (code {code})")))?;
        Ok(PlanInput {
            player,
            shaders: self.shaders,
            media,
            videos: HashSet::new(),
        })
    }
}

/// The shaders of a render plan's wire JSON (`render_plan_wire_json`), in pass order.
pub fn shaders_from_render(render: &Value) -> Result<Vec<PassShader>, Error> {
    let mut out = Vec::new();
    collect_shaders(render.get("passes").unwrap_or(&Value::Null), &mut out)?;
    Ok(out)
}

/// Each pass's shader in the order the core numbers the passes: a loop's start, body, then next.
fn collect_shaders(nodes: &Value, out: &mut Vec<PassShader>) -> Result<(), Error> {
    for node in nodes.as_array().into_iter().flatten() {
        match node.get("kind").and_then(Value::as_str) {
            Some(kind @ ("render" | "compute")) => {
                let program = node
                    .get("program")
                    .ok_or_else(|| Error::Project("a pass has no program".into()))?;
                out.push(if kind == "render" {
                    PassShader::from_wire(program)?
                } else {
                    PassShader::from_compute_wire(program)?
                });
            }
            Some("copy") => {}
            Some("loop") => {
                for key in ["start", "body", "next"] {
                    collect_shaders(node.get(key).unwrap_or(&Value::Null), out)?;
                }
            }
            _ => return Err(Error::Project("the render plan has an unknown node".into())),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::inflate;
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use std::io::Write;

    #[test]
    fn inflation_stops_past_the_limit() {
        let payload = vec![7u8; 1000];
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&payload).expect("compresses");
        let packed = encoder.finish().expect("compresses");

        assert_eq!(inflate(&packed, 1000).expect("within the limit"), payload);
        assert!(inflate(&packed, 999).is_err());
    }
}
