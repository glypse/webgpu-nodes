use super::*;
use crate::graph::GraphModel;
use crate::passes::TextureFormat;
use crate::testing::TestGraph;
use crate::types::InputValue;

const CANVAS: [f64; 2] = [4.0, 4.0];

fn options(resolution: [f64; 2]) -> EvalOptions {
    EvalOptions {
        resolution,
        ..EvalOptions::default()
    }
}

fn at(model: &GraphModel, node: &str, handle: &str, uv: [f64; 2], resolution: [f64; 2]) -> Value {
    evaluate_with(model, node, handle, &options(resolution), uv).expect("evaluates")
}

fn close(a: &[f64], b: &[f64]) {
    assert_eq!(a.len(), b.len(), "{a:?} vs {b:?}");
    for (x, y) in a.iter().zip(b) {
        assert!((x - y).abs() < 1e-9, "{a:?} vs {b:?}");
    }
}

/// A Render Texture of `format`, at `scale` of the canvas, drawing the UV.
fn uv_texture(g: &mut TestGraph, scale: f64) -> (String, String) {
    let uv = g.add("uv");
    let texture = g.add("render-texture");
    let item = g.model.render_items_of(&texture)[0].id.clone();
    g.model
        .set_render_item_format(&texture, &item, TextureFormat::Rgba32Float);
    g.set(&texture, "scale", scale);
    g.link((&uv, "uv"), (&texture, &item));
    (texture, item)
}

fn sample_of(extension: f64, interpolation: f64) -> (TestGraph, String) {
    let mut g = TestGraph::new();
    let (texture, item) = uv_texture(&mut g, 0.5);
    let sample = g.add("sample-texture");
    g.link((&texture, &item), (&sample, "texture"));
    g.set(&sample, "extension", extension);
    g.set(&sample, "interpolation", interpolation);
    (g, sample)
}

#[test]
fn linear_sampling_blends_the_four_texels_around_a_point() {
    // The 2x2 texture holds the UV of each texel's centre; the middle of it blends them all.
    let (g, sample) = sample_of(0.0, 0.0);
    close(
        &at(&g.model, &sample, "color", [0.5, 0.5], CANVAS),
        &[0.5, 0.5, 0.0, 0.0],
    );
}

#[test]
fn closest_sampling_reads_one_texel() {
    let (g, sample) = sample_of(0.0, 1.0);
    // Texel (1, 1) of the 2x2 texture: its centre is UV (0.75, 0.25).
    close(
        &at(&g.model, &sample, "color", [0.5, 0.5], CANVAS),
        &[0.75, 0.25, 0.0, 0.0],
    );
    close(
        &at(&g.model, &sample, "color", [0.25, 0.75], CANVAS),
        &[0.25, 0.75, 0.0, 0.0],
    );
}

#[test]
fn extensions_address_texels_past_the_edge() {
    // Past the right edge the texel index is 2: repeat wraps to 0, mirror and clamp give 1.
    let uv = [1.25, 0.75];
    let (g, sample) = sample_of(1.0, 1.0);
    close(
        &at(&g.model, &sample, "color", uv, CANVAS),
        &[0.25, 0.75, 0.0, 0.0],
    );
    let (g, sample) = sample_of(2.0, 1.0);
    close(
        &at(&g.model, &sample, "color", uv, CANVAS),
        &[0.75, 0.75, 0.0, 0.0],
    );
    let (g, sample) = sample_of(0.0, 1.0);
    close(
        &at(&g.model, &sample, "color", uv, CANVAS),
        &[0.75, 0.75, 0.0, 0.0],
    );
    let (g, sample) = sample_of(3.0, 1.0);
    close(&at(&g.model, &sample, "color", uv, CANVAS), &[0.0; 4]);
}

#[test]
fn linear_repeat_wraps_each_neighbour_so_the_seam_blends_opposite_edges() {
    // Texels of a 4x4 texture hold the UV of their centres. Each of the four
    // texels a linear sample reads wraps on its own, so a point past the left
    // edge blends the last column with the first, not with the edge texel twice.
    let mut g = TestGraph::new();
    let (texture, item) = uv_texture(&mut g, 1.0);
    let sample = g.add("sample-texture");
    g.link((&texture, &item), (&sample, "texture"));
    g.set(&sample, "extension", 1.0);
    g.set(&sample, "interpolation", 0.0);
    let canvas = [4.0, 4.0];
    // u = -0.12: x = -0.98, so the weight 0.02 is on column 0 and 0.98 on column 3 (red 0.125 and 0.875).
    close(
        &at(&g.model, &sample, "color", [-0.12, 0.5], canvas),
        &[0.86, 0.5, 0.0, 0.0],
    );
    // u = 0.08: x = -0.18, so column 0 gets 0.82 and column 3 gets 0.18.
    close(
        &at(&g.model, &sample, "color", [0.08, 0.5], canvas),
        &[0.26, 0.5, 0.0, 0.0],
    );
    // u = 1.28: x = 4.62, past the right edge, so columns 0 and 1 blend with weights 0.38 and 0.62.
    close(
        &at(&g.model, &sample, "color", [1.28, 0.5], canvas),
        &[0.28, 0.5, 0.0, 0.0],
    );
    // The same wrap on the other axis: v = 1.12 (uv.y = -0.12) blends row 3 and row 0 (green 0.125 and 0.875).
    close(
        &at(&g.model, &sample, "color", [0.5, -0.12], canvas),
        &[0.5, 0.86, 0.0, 0.0],
    );
    close(
        &at(&g.model, &sample, "color", [-0.12, -0.12], canvas),
        &[0.86, 0.86, 0.0, 0.0],
    );
}

#[test]
fn mirror_extension_wraps_the_texel_index_back_across_the_edge() {
    // Index -1 mirrors to 0 and index 2 mirrors to 1.
    let (g, sample) = sample_of(2.0, 1.0);
    close(
        &at(&g.model, &sample, "color", [-0.25, 0.75], CANVAS),
        &[0.25, 0.75, 0.0, 0.0],
    );
}

/// A 4x4 texture of the UV, with mips on, sampled at a level.
fn mipped(level: f64) -> (GraphModel, String) {
    let mut g = TestGraph::new();
    let (texture, item) = uv_texture(&mut g, 1.0);
    g.model.update_node_data(&texture, |d| {
        d.settings.insert("mips".to_owned(), "on".to_owned());
    });
    let sample = g.add("sample-texture");
    g.link((&texture, &item), (&sample, "texture"));
    g.set(&sample, "interpolation", 1.0);
    g.set(&sample, "level", level);
    (g.model, sample)
}

#[test]
fn a_mip_level_is_the_box_filter_of_the_level_before() {
    // Level 1 of the 4x4 UV texture averages 2x2 blocks: the first is at UV (0.25, 0.75).
    let (model, sample) = mipped(1.0);
    close(
        &at(&model, &sample, "color", [0.25, 0.75], CANVAS),
        &[0.25, 0.75, 0.0, 0.0],
    );
    let (model, sample) = mipped(2.0);
    close(
        &at(&model, &sample, "color", [0.5, 0.5], CANVAS),
        &[0.5, 0.5, 0.0, 0.0],
    );
}

#[test]
fn a_fractional_level_blends_the_two_levels_either_side() {
    // A linear function of position is the same at every level, so the blend keeps it.
    let (mut model, sample) = mipped(0.5);
    model.set_input_value(&sample, "interpolation", Some(0.0.into()));
    close(
        &at(&model, &sample, "color", [0.3, 0.7], CANVAS),
        &[0.3, 0.7, 0.0, 0.0],
    );
}

#[test]
fn texture_size_gives_the_size_texel_and_levels_of_a_level() {
    let mut g = TestGraph::new();
    let (texture, item) = uv_texture(&mut g, 1.0);
    g.model.update_node_data(&texture, |d| {
        d.settings.insert("mips".to_owned(), "on".to_owned());
    });
    let size = g.add("texture-size");
    g.link((&texture, &item), (&size, "texture"));
    g.set(&size, "level", 1.0);
    let out = g.output();
    g.link((&size, "size"), (&out, "color"));
    let model = g.model;
    close(&at(&model, &size, "size", [0.5, 0.5], CANVAS), &[2.0, 2.0]);
    close(&at(&model, &size, "texel", [0.5, 0.5], CANVAS), &[0.5, 0.5]);
    close(&at(&model, &size, "levels", [0.5, 0.5], CANVAS), &[3.0]);
}

#[test]
fn load_texel_reads_the_texel_at_integer_coordinates_clamped_into_the_texture() {
    let mut g = TestGraph::new();
    let (texture, item) = uv_texture(&mut g, 1.0);
    let load = g.add("load-texel");
    g.link((&texture, &item), (&load, "texture"));
    g.set(&load, "texel", InputValue::vector(&[1.0, 0.0]));
    let model = g.model;
    // Row 0 (top), column 1: UV (1.5/4, 1 - 0.5/4).
    close(
        &at(&model, &load, "value", [0.5, 0.5], CANVAS),
        &[0.375, 0.875, 0.0, 0.0],
    );
    let mut g = TestGraph::new();
    let (texture, item) = uv_texture(&mut g, 1.0);
    let load = g.add("load-texel");
    g.link((&texture, &item), (&load, "texture"));
    g.set(&load, "texel", InputValue::vector(&[9.0, -3.0]));
    let model = g.model;
    // Past the corners the texel is clamped to the top-right one, the top row being the largest y.
    close(
        &at(&model, &load, "value", [0.5, 0.5], CANVAS),
        &[0.875, 0.875, 0.0, 0.0],
    );
}

#[test]
fn a_render_texture_is_drawn_once_for_every_pixel_that_reads_it() {
    let mut g = TestGraph::new();
    let time = g.add("time");
    let texture = g.add("render-texture");
    let item = g.model.render_items_of(&texture)[0].id.clone();
    g.model
        .set_render_item_format(&texture, &item, TextureFormat::Rgba32Float);
    g.set(&texture, "scale", 1.0);
    g.link((&time, "time"), (&texture, &item));
    let sample = g.add("sample-texture");
    g.link((&texture, &item), (&sample, "texture"));
    let model = g.model;
    let options = EvalOptions {
        resolution: CANVAS,
        clock: Clock {
            time: 2.5,
            delta: 0.0,
            frame: 0.0,
        },
        ..EvalOptions::default()
    };
    let value = evaluate_with(&model, &sample, "color", &options, [0.5, 0.5]).expect("evaluates");
    close(&value, &[2.5, 2.5, 2.5, 2.5]);
}

#[test]
fn a_render_texture_at_the_canvas_size_reads_the_canvas_size() {
    let mut g = TestGraph::new();
    let (texture, item) = uv_texture(&mut g, 1.0);
    let size = g.add("texture-size");
    g.link((&texture, &item), (&size, "texture"));
    let model = g.model;
    close(&at(&model, &size, "size", [0.5, 0.5], CANVAS), &[4.0, 4.0]);
}

#[test]
fn the_batch_gives_the_per_pixel_values() {
    let (g, sample) = sample_of(3.0, 0.0);
    let options = options(CANVAS);
    let pixels: Vec<[f64; 2]> = (0..4)
        .flat_map(|y| {
            (0..4).map(move |x| [(f64::from(x) + 0.5) / 4.0, 1.0 - (f64::from(y) + 0.5) / 4.0])
        })
        .collect();
    let batch = g
        .model
        .cpu_evaluate_pixels(&sample, "color", &options, &pixels)
        .expect("evaluates");
    assert_eq!(batch.len(), pixels.len() * 4);
    for (i, uv) in pixels.iter().enumerate() {
        let value = evaluate_with(&g.model, &sample, "color", &options, *uv).expect("evaluates");
        close(&batch[i * 4..i * 4 + 4], &canvas_colour(&value));
    }
}

/// A 64x64 sweep of a library group's first output, its program compiled once.
fn sweep_bench(id: &str) {
    let mut model = GraphModel::default();
    let entry = crate::library::entries()
        .iter()
        .find(|e| e.id == id)
        .expect("entry");
    let node = model
        .add_group_instance(&entry.reference, crate::graph::Point::default())
        .expect("adds");
    let desc = model.resolve_descriptor(model.root().node(&node).unwrap());
    let handle = desc.outputs[0].id.clone();
    let options = EvalOptions {
        resolution: [64.0, 64.0],
        ..EvalOptions::default()
    };
    let pixels: Vec<[f64; 2]> = (0..64)
        .flat_map(|y| {
            (0..64).map(move |x| {
                [
                    (f64::from(x) + 0.5) / 64.0,
                    1.0 - (f64::from(y) + 0.5) / 64.0,
                ]
            })
        })
        .collect();
    let started = std::time::Instant::now();
    let colours = model
        .cpu_evaluate_pixels(&node, &handle, &options, &pixels)
        .expect("evaluates");
    let elapsed = started.elapsed();
    assert_eq!(colours.len(), pixels.len() * 4);
    eprintln!(
        "BENCH {id}: 64x64 in {elapsed:?} ({:.2} us/px)",
        elapsed.as_secs_f64() * 1e6 / 4096.0
    );
}

#[test]
#[ignore = "a benchmark, run by hand in release"]
fn voronoi_sweep_bench() {
    sweep_bench("std-fractal-voronoi");
}

#[test]
#[ignore = "a benchmark, run by hand in release"]
fn simpler_sweep_benches() {
    for id in [
        "std-hash",
        "std-opensimplex-noise",
        "std-fractal-noise",
        "std-voronoi-texture",
    ] {
        sweep_bench(id);
    }
}

#[test]
fn a_linear_weight_within_a_256th_of_a_texel_snaps_to_its_texel() {
    // Texel 0 of the 4x4 texture holds (0.125, 0.125). A point 0.002 texel off its
    // centre gets a weight of 0.002 on texel 1 and snaps to texel 0; 0.01 blends.
    let mut g = TestGraph::new();
    let (texture, item) = uv_texture(&mut g, 1.0);
    let sample = g.add("sample-texture");
    g.link((&texture, &item), (&sample, "texture"));
    g.set(&sample, "extension", 1.0);
    g.set(&sample, "interpolation", 0.0);
    let canvas = [4.0, 4.0];
    let texel = 0.125;
    close(
        &at(
            &g.model,
            &sample,
            "color",
            [texel + 0.002 / 4.0, texel],
            canvas,
        ),
        &[0.125, 0.125, 0.0, 0.0],
    );
    close(
        &at(
            &g.model,
            &sample,
            "color",
            [texel - 0.002 / 4.0, texel],
            canvas,
        ),
        &[0.125, 0.125, 0.0, 0.0],
    );
    close(
        &at(
            &g.model,
            &sample,
            "color",
            [texel + 0.01 / 4.0, texel],
            canvas,
        ),
        &[0.125 + 0.01 * 0.25, 0.125, 0.0, 0.0],
    );
}
