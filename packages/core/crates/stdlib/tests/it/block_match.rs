//! Block Match on two images, one the other shifted: every block finds the shift to a fraction of a pixel,
//! evaluated on the CPU, and every pass it takes is valid WGSL.

use group_text::build;
use serde_json::json;
use shader_graph::codegen::plan_passes;
use shader_graph::evaluate::evaluate;
use shader_graph::graph::{GraphModel, GraphProject, IdSource};
use shader_graph::library;

const SIZE: i32 = 32;
const BLOCK: i32 = 8;
/// How far the content moves from the previous frame to the current one, in texels, y down.
const SHIFT: (i32, i32) = (3, -2);

/// A probe reading block (bx, by) of Block Match's vectors, between a noise image and the
/// same noise `SHIFT` earlier.
fn probe(bx: i32, by: i32) -> String {
    let (dx, dy) = SHIFT;
    format!(
        r#"group probe {{
  let x = floor(uv().x * {SIZE})
  let y = floor((1 - uv().y) * {SIZE})
  let frames = render @size(px({SIZE}, {SIZE})) {{
    @format(rgba32float) out current = vec4f(fract(sin(x * 12.9898 + y * 78.233) * 43758.5453))
    @format(rgba32float) out previous = vec4f(fract(sin((x + {dx}) * 12.9898 + (y + {dy}) * 78.233) * 43758.5453))
  }}
  let matched = block_match(frames.current, frames.previous, block = {BLOCK}, radius = 4, penalty = 0.0001)
  out result: vec4f = load_texel(matched, vec2i({bx}, {by}), 0)
}}
"#
    )
}

fn result_of(source: &str) -> [f64; 4] {
    let built = build(source).unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("{}\n{source}", lines.join("\n"))
    });
    let definition = &built.entries[0].definition;
    let output = definition
        .outputs
        .iter()
        .find(|o| o.key.as_deref() == Some("result"))
        .expect("an output named result")
        .id
        .clone();
    let project = json!({
        "definitions": {
            "__root__": {
                "nodes": [
                    { "id": "out", "type": "frag-output", "data": {}, "position": { "x": 0, "y": 0 } },
                    { "id": "probe", "type": "node-group", "data": {}, "position": { "x": 0, "y": 0 },
                      "group": { "definitionRef": "probe", "locked": false } }
                ],
                "edges": [{ "id": "e", "source": "probe", "target": "out",
                    "sourceHandle": output, "targetHandle": "color" }]
            },
            "probe": definition
        },
        "settings": { "canvas": { "width": 8, "height": 8, "followPreview": false },
            "timing": { "fps": 60, "realtime": true }, "colorSpace": "srgb" },
        "assets": []
    });
    let mut project = GraphProject::from_json(&project.to_string()).expect("the project loads");
    library::register(&mut project);
    let model = GraphModel::with_ids(project, IdSource::sequential());
    let program = model.generate().unwrap_or_else(|e| panic!("{e}\n{source}"));
    for pass in plan_passes(&program.plan.passes) {
        let code = pass.program.code();
        let module = naga::front::wgsl::parse_str(code)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(code)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{e:?}\n{code}"));
    }
    let value = evaluate(&model, "probe", &output).unwrap_or_else(|e| panic!("{e:?}\n{source}"));
    [value[0], value[1], value[2], value[3]]
}

#[test]
fn every_block_finds_the_shift() {
    let (dx, dy) = SHIFT;
    // In UV units, whose y points up.
    let want = [
        f64::from(dx) / f64::from(SIZE),
        -f64::from(dy) / f64::from(SIZE),
    ];
    let blocks = SIZE / BLOCK;
    for by in 0..blocks {
        for bx in 0..blocks {
            let got = result_of(&probe(bx, by));
            // Under a pixel is fitted to the differences either side of the match, which where
            // the content left the picture aren't alike: up to half a pixel off there.
            let inside = bx > 0 && by > 0 && bx < blocks - 1 && by < blocks - 1;
            let within = if inside { 0.05 } else { 0.5 } / f64::from(SIZE);
            let off = (got[0] - want[0]).abs().max((got[1] - want[1]).abs());
            println!("block ({bx}, {by}): off by {} px", off * f64::from(SIZE));
            assert!(off <= within, "block ({bx}, {by}): {got:?}, not {want:?}");
            assert_eq!(got[3], 1.0, "block ({bx}, {by})");
        }
    }
}

/// A probe reading block (bx, by) of Block Motion's vectors on a 128 by 128 image of smooth
/// waves, moved by `shift`.
fn motion_probe(bx: i32, by: i32, shift: (i32, i32)) -> String {
    let (dx, dy) = shift;
    let wave = |x: &str, y: &str| {
        format!(
            "sin({x} * 0.11 + {y} * 0.05) + sin({x} * 0.04 - {y} * 0.09) * 0.7 + sin(({x} + {y}) * 0.15) * 0.4"
        )
    };
    let now = wave("x", "y");
    let before = wave(&format!("(x + {dx})"), &format!("(y + {dy})"));
    format!(
        r#"group probe {{
  let x = floor(uv().x * 128)
  let y = floor((1 - uv().y) * 128)
  let frames = render @size(px(128, 128)) {{
    @format(rgba32float) out current = vec4f(vec3f({now} * 0.2 + 0.5), 1)
    @format(rgba32float) out previous = vec4f(vec3f({before} * 0.2 + 0.5), 1)
  }}
  let moved = block_motion(frames.current, frames.previous, block = 8, radius = 16, penalty = 0.0001)
  out result: vec4f = load_texel(moved.vectors, vec2i({bx}, {by}), 0)
}}
"#
    )
}

#[test]
fn block_motion_finds_a_shift_beyond_its_refinement() {
    let shift = (11, -6);
    let want = [11.0 / 128.0, 6.0 / 128.0];
    // Blocks whose search stays inside the image: at the edges it clamps, and nothing matches.
    for (bx, by) in [(4, 4), (8, 8), (12, 5), (5, 11)] {
        let got = result_of(&motion_probe(bx, by, shift));
        let off = (got[0] - want[0]).abs().max((got[1] - want[1]).abs()) * 128.0;
        println!("block ({bx}, {by}): off by {off} px");
        assert!(off < 0.1, "block ({bx}, {by}): {got:?}, not {want:?}");
    }
}
