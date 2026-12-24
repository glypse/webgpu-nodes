//! Draws one frame of an export's `project.bin` and writes it as a PNG.
//!
//! `render <project.bin> <time seconds> <width> <height> <out.png>`
//!
//! The frame is the one the project clock shows at `time` (at the export's fps); the
//! image is what the export's colour space presents, as the browser would show it.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use player_core::player::{ColourSpace, FrameInputs, Present, PresentTo};
use player_wgpu::{FrameRequest, Project, Renderer};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [project_path, time, width, height, out] = args.as_slice() else {
        eprintln!("usage: render <project.bin> <time seconds> <width> <height> <out.png>");
        return ExitCode::from(2);
    };
    match render(project_path, time, width, height, out) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("render: {message}");
            ExitCode::FAILURE
        }
    }
}

fn render(
    project_path: &str,
    time: &str,
    width: &str,
    height: &str,
    out: &str,
) -> Result<(), String> {
    let time: f64 = time.parse().map_err(|_| "the time isn't a number")?;
    let width: u32 = width
        .parse()
        .map_err(|_| "the width isn't a whole number")?;
    let height: u32 = height
        .parse()
        .map_err(|_| "the height isn't a whole number")?;
    let bytes = fs::read(project_path).map_err(|e| format!("{project_path}: {e}"))?;
    let project = Project::read(&bytes).map_err(|e| e.to_string())?;

    let folder = Path::new(project_path).parent().unwrap_or(Path::new("."));
    let mut media = HashMap::new();
    for (id, path) in &project.assets {
        let file = folder.join(path);
        let data = fs::read(&file).map_err(|e| format!("asset {id}: {}: {e}", file.display()))?;
        media.insert(id.clone(), data);
    }

    let fps = project.fps;
    let colour = if project.display_p3 {
        ColourSpace::DisplayP3
    } else {
        ColourSpace::Srgb
    };
    let frame = (time * fps).floor();
    let mut renderer = Renderer::headless().map_err(|e| e.to_string())?;
    let mut plan = renderer
        .compile(project.plan_input(media).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    renderer
        .draw(
            &mut plan,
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
        .map_err(|e| e.to_string())?;

    let id = plan
        .presented()
        .ok_or("the frame presented nowhere to read back")?;
    let texture = plan
        .texture(id)
        .ok_or_else(|| format!("the readback texture {id} isn't made"))?;
    let pixels = renderer.read_rgba8(texture).map_err(|e| e.to_string())?;
    let image = image::RgbaImage::from_raw(width, height, pixels)
        .ok_or("the pixels don't fill the image")?;
    image.save(out).map_err(|e| format!("{out}: {e}"))?;
    Ok(())
}
