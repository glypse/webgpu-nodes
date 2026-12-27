//! The groups of `groups/compute`, called by throwaway groups that make their own images:
//! evaluated on the CPU against what the image gives, and every pass checked as WGSL.

use group_text::build;
use serde_json::json;
use shader_graph::codegen::plan_passes;
use shader_graph::evaluate::evaluate;
use shader_graph::graph::{GraphModel, GraphProject, IdSource};
use shader_graph::library;
use stdlib::build::BuiltGroup;
use stdlib::validate::validate_groups;

/// A project whose root draws the output `result` of the one group in `source`, and that
/// output's id.
fn model_of(source: &str) -> (GraphModel, String) {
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
    (
        GraphModel::with_ids(project, IdSource::sequential()),
        output,
    )
}

/// The value the group in `source` gives, once every pass it takes is valid WGSL.
fn result_of(source: &str) -> [f64; 4] {
    let (model, output) = model_of(source);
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

/// The colour of the texel (x, y) of the test image, counted from the top left: a ramp, a
/// ramp going down below zero, a value with no pattern along either axis, and one.
fn texel(x: i32, y: i32) -> [f64; 4] {
    let ramp = f64::from(x + y * 16);
    [ramp, -ramp, f64::from((x * 7 + y * 5) % 11), 1.0]
}

/// A group reading `value` with that image, `width` by `height`, as `image.color`.
fn on_image(width: i32, height: i32, value: &str) -> String {
    format!(
        r#"group probe {{
  let x = floor(uv().x * {width})
  let y = floor((1 - uv().y) * {height})
  let ramp = x + y * 16
  let image = render @size(px({width}, {height})) {{
    @format(rgba32float) out color = vec4f(ramp, -ramp, mod(x * 7 + y * 5, 11), 1)
  }}
  out result: vec4f = {value}
}}
"#
    )
}

/// The texels of the image in a block, joined channel by channel.
fn joined(
    (width, height): (i32, i32),
    block: i32,
    (bx, by): (i32, i32),
    start: f64,
    join: impl Fn(f64, f64) -> f64,
) -> [f64; 4] {
    let mut result = [start; 4];
    for y in by * block..((by + 1) * block).min(height) {
        for x in bx * block..((bx + 1) * block).min(width) {
            for (r, c) in result.iter_mut().zip(texel(x, y)) {
                *r = join(*r, c);
            }
        }
    }
    result
}

fn assert_close(got: [f64; 4], want: [f64; 4], what: &str) {
    for (g, w) in got.iter().zip(want) {
        assert!(
            (g - w).abs() <= 1e-4 * w.abs().max(1.0),
            "{what}: {got:?}, not {want:?}"
        );
    }
}

/// Block sizes that divide the image, that leave partial blocks at both edges, that take more
/// texels than a workgroup has invocations, and of one texel.
const BLOCKS: [((i32, i32), i32); 4] = [((16, 16), 4), ((10, 6), 4), ((16, 13), 12), ((3, 2), 1)];

#[test]
fn reduce_texture_joins_each_block() {
    for (size, block) in BLOCKS {
        let last = ((size.0 - 1) / block, (size.1 - 1) / block);
        for cell in [(0, 0), (last.0, 0), last] {
            let of = |operation: &str| {
                result_of(&on_image(
                    size.0,
                    size.1,
                    &format!(
                        "load_texel(reduce_texture(image.color, {operation}, {block}), vec2i({}, {}), 0)",
                        cell.0, cell.1
                    ),
                ))
            };
            let what = format!("{size:?} by {block}, block {cell:?}");
            let sum = joined(size, block, cell, 0.0, |a, b| a + b);
            assert_close(of("sum"), sum, &format!("sum of {what}"));
            assert_close(
                of("mean"),
                sum.map(|s| s / sum[3]),
                &format!("mean of {what}"),
            );
            assert_close(
                of("minimum"),
                joined(size, block, cell, f64::INFINITY, f64::min),
                &format!("minimum of {what}"),
            );
            assert_close(
                of("maximum"),
                joined(size, block, cell, f64::NEG_INFINITY, f64::max),
                &format!("maximum of {what}"),
            );
        }
    }
}

#[test]
fn reduce_texture_has_a_texel_per_block() {
    let size = result_of(&on_image(
        10,
        6,
        "vec4f(vec2f(texture_size(reduce_texture(image.color, sum, 4), 0).size), 0, 0)",
    ));
    assert_eq!(size, [3.0, 2.0, 0.0, 0.0]);
}

#[test]
fn texture_statistics_cover_the_whole_texture() {
    // One texel, a square side, a side one past a square, and a long one.
    for size in [(1, 1), (16, 16), (17, 9), (3, 40)] {
        let of = |output: &str| {
            result_of(&on_image(
                size.0,
                size.1,
                &format!("texture_statistics(image.color).{output}"),
            ))
        };
        let whole = size.0.max(size.1);
        let sum = joined(size, whole, (0, 0), 0.0, |a, b| a + b);
        assert_close(
            of("mean"),
            sum.map(|s| s / sum[3]),
            &format!("mean of {size:?}"),
        );
        assert_close(
            of("min"),
            joined(size, whole, (0, 0), f64::INFINITY, f64::min),
            &format!("min of {size:?}"),
        );
        assert_close(
            of("max"),
            joined(size, whole, (0, 0), f64::NEG_INFINITY, f64::max),
            &format!("max of {size:?}"),
        );
    }
}

/// What every invocation of a workgroup gets from Workgroup Reduce, whose value is its own
/// index and whose key has its least and greatest value at two invocations each.
fn reduced_by_workgroup(workgroup: i32, operation: &str, invocation: i32) -> [f64; 4] {
    result_of(&format!(
        r#"group probe {{
  compute @workgroup({workgroup}, {workgroup}) as cell {{
    @format(rgba32float) @size(px({workgroup}, {workgroup})) state cells: vec4f
    let index = f32(invocation().local_index)
    let key = abs(mod(index, 8) - 4)
    let reduced = workgroup_reduce(vec2f(index, -index), {operation}, key)
    cells = vec4f(reduced.value, reduced.key, 1)
  }}
  out result: vec4f = load_texel(cells, vec2i({}, {}), 0)
}}
"#,
        invocation % workgroup,
        invocation / workgroup
    ))
}

#[test]
fn workgroup_reduce_gives_every_invocation_the_workgroups_result() {
    for workgroup in [4, 8, 16] {
        let count = workgroup * workgroup;
        let last = f64::from(count - 1);
        let sum = last * f64::from(count) / 2.0;
        for invocation in [0, 5, count - 1] {
            let value = |operation: &str| {
                let [x, y, _, _] = reduced_by_workgroup(workgroup, operation, invocation);
                [x, y]
            };
            assert_eq!(value("sum"), [sum, -sum], "{workgroup}, {invocation}");
            assert_eq!(value("minimum"), [0.0, -last], "{workgroup}, {invocation}");
            assert_eq!(value("maximum"), [last, 0.0], "{workgroup}, {invocation}");
        }
    }
}

#[test]
fn workgroup_reduce_keeps_the_first_value_of_the_best_key() {
    for workgroup in [4, 8, 16] {
        for invocation in [0, workgroup * workgroup - 1] {
            // Keys run 4 3 2 1 0 1 2 3 and repeat, so the least is first at 4 and the greatest at 0.
            assert_eq!(
                reduced_by_workgroup(workgroup, "argmin", invocation),
                [4.0, -4.0, 0.0, 1.0]
            );
            assert_eq!(
                reduced_by_workgroup(workgroup, "argmax", invocation),
                [0.0, 0.0, 4.0, 1.0]
            );
        }
    }
}

#[test]
fn reductions_read_whichever_size_comes_first() {
    // Reading the first reduction's size while the second's is wanted elsewhere, and the
    // other way round: each is sized from what it reads alone.
    for (value, want) in [
        ("vec4f(first, second)", [4.0, 3.0, 2.0, 1.0]),
        ("vec4f(second, first)", [2.0, 1.0, 4.0, 3.0]),
    ] {
        let source = on_image(16, 9, value).replace(
            "  out result",
            "  let once = reduce_texture(image.color, sum, 4)
  let twice = reduce_texture(once, sum, 3)
  let first = vec2f(texture_size(once, 0).size)
  let second = vec2f(texture_size(twice, 0).size)
  out result",
        );
        assert_eq!(result_of(&source), want, "{value}");
    }
}

#[test]
fn a_workgroup_read_in_a_case_reads_what_every_invocation_shared() {
    // Each iteration picks a read by its parity; a case shares nothing of its own.
    let source = "group probe {\n  compute @workgroup(8, 8) as cell {\n    @format(rgba32float) @size(px(8, 8)) state value: f32\n    let a = workgroup_share(f32(invocation().local_index))\n    let b = workgroup_share(f32(invocation().local_index) + 100)\n    repeat 3 as j {\n      state sum: f32 = 0\n      sum += [workgroup_read(a, u32(j)), workgroup_read(b, u32(j))][j % 2]\n    }\n    value = sum\n  }\n  out result: vec4f = vec4f(load_texel(value, vec2i(3, 2), 0).x)\n}\n";
    assert_eq!(result_of(source)[0], 103.0);
}

#[test]
fn an_output_without_a_type_that_carries_a_buffer_is_checked_by_an_element() {
    let source = "group g \"G\" {\n  compute @domain(px(4, 4)) as cell {\n    @length(16) @mode(add) state h: buffer<u32>\n    h[cell.texel.x] = 1u\n  }\n  out h = h\n}\n";
    let entries = build(source).expect("builds").entries;
    let groups: Vec<BuiltGroup> = entries.into_iter().map(BuiltGroup::new).collect();
    assert_eq!(validate_groups(&groups, &["g"]), Vec::<String>::new());
}
