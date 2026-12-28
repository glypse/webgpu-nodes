//! Draws one frame of a loaded project with `player-wgpu` and returns it as a PNG.
//! The steps are the ones the editor's preview and `player-wgpu`'s render example take.

use std::collections::{HashMap, HashSet};
use std::io::Cursor;

use base64::Engine as _;
use image::ImageFormat;
use player_core::player::{ColourSpace, FrameInputs, Player, Present, PresentTo};
use player_wgpu::{Error as GpuError, FrameRequest, PlanInput, Renderer, shaders_from_render};
use rmcp::model::{CallToolResult, ContentBlock};
use shader_graph::assets::AssetKind;
use shader_graph::codegen::{ShaderOptions, render_plan_wire_json, to_player_plan};
use shader_graph::graph::{ColorSpace, ROOT_ID};

use crate::session::Loaded;

/// The frame is the one the project clock shows at `time`, at the project's fps.
pub fn render(
    renderer: &mut Renderer,
    loaded: &Loaded,
    time: f64,
    width: u32,
    height: u32,
    live: &[(String, f64)],
) -> Result<CallToolResult, String> {
    let model = &loaded.model;
    let project = model.project();

    let mut media = HashMap::new();
    for asset in &project.assets {
        // A recording's values aren't media: no node reads it (and `render` takes its values by name).
        if asset.kind() == AssetKind::Recording {
            continue;
        }
        match loaded.files.get(asset.file()) {
            Some(bytes) => {
                media.insert(asset.id().to_owned(), bytes.clone());
            }
            None if asset.kind() == AssetKind::Video => {}
            None => {
                return Err(format!(
                    "The asset \"{}\" has no file loaded, so it can't be drawn. Open the bundle or the folder that holds {}.",
                    asset.id(),
                    asset.file()
                ));
            }
        }
    }

    let cached = model
        .render_plan(&ShaderOptions {
            glsl: false,
            uniform_scopes: vec![ROOT_ID.to_owned()],
            ..ShaderOptions::default()
        })
        .map_err(|e| {
            format!("The project doesn't generate a shader: {e}. Run diagnostics for the reason.")
        })?;
    let (player_plan, program) =
        to_player_plan(&cached.plan).map_err(|e| format!("The plan can't be recorded: {e}"))?;
    let shaders = shaders_from_render(&render_plan_wire_json(&cached.plan))
        .map_err(|e| format!("The shaders can't be read: {e}"))?;
    let mut player = Player::load(player_plan, program)
        .map_err(|code| format!("The player can't load the plan (code {code})."))?;
    let uniforms = shader_graph::codegen::plan_uniforms_text(&cached.plan, project)
        .into_iter()
        .map(|(name, value)| (name, value.values))
        .collect();
    player.set_uniforms(uniforms);

    let fps = project.settings.timing.fps;
    let frame = (time * fps).floor();
    let colour = match project.settings.color_space {
        ColorSpace::Srgb => ColourSpace::Srgb,
        ColorSpace::DisplayP3 => ColourSpace::DisplayP3,
    };

    let gpu = |e: GpuError| match e {
        GpuError::VideoUnsupported(asset) => format!(
            "The native renderer doesn't decode video yet (asset {asset}). Remove the video from the frame to render it."
        ),
        other => other.to_string(),
    };
    let mut compiled = renderer
        .compile(PlanInput {
            player,
            shaders,
            media,
            videos: HashSet::new(),
        })
        .map_err(gpu)?;
    compiled.set_live(live);
    renderer
        .draw(
            &mut compiled,
            FrameRequest {
                inputs: FrameInputs {
                    time: frame / fps,
                    delta: 1.0 / fps,
                    frame,
                },
                canvas: (width, height),
                colour,
                present: Some(Present {
                    to: PresentTo::Readback,
                    colour,
                    premultiply: false,
                    held: false,
                }),
                exact_media: false,
                surface: None,
            },
        )
        .map_err(gpu)?;

    let id = compiled
        .presented()
        .ok_or("The frame presented nowhere to read back.")?;
    let texture = compiled
        .texture(id)
        .ok_or_else(|| format!("The readback texture {id} isn't made."))?;
    let pixels = renderer.read_rgba8(texture).map_err(gpu)?;
    let image = image::RgbaImage::from_raw(width, height, pixels)
        .ok_or("The pixels don't fill the image.")?;
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .map_err(|e| format!("The PNG can't be written: {e}"))?;

    let summary = format!(
        "rendered {width}x{height} PNG at {time} s (frame {frame}, {fps} fps, {} passes)",
        cached.plan.flat_passes().len()
    );
    Ok(CallToolResult::success(vec![
        ContentBlock::image(
            base64::engine::general_purpose::STANDARD.encode(&png),
            "image/png",
        ),
        ContentBlock::text(summary),
    ]))
}
