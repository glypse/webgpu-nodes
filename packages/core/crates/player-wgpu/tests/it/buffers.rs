//! Storage buffers, on a plan made by hand: a compute pass writes one and a
//! render pass reads it. The GPU test skips without an adapter.

use std::collections::{HashMap, HashSet};

use frame_ir::Program;
use player_core::commands::{BIND_BUFFERS, CREATE_BUFFER, FILL_BUFFER, FREE_TEXTURE};
use player_core::player::{ColourSpace, FrameInputs, Player};
use player_plan::{
    Arg, Base, Binding, Block, Dispatch, DispatchOver, Format, Loop, Node, Pass, Plan, Resource,
    Size, Source, TARGET,
};
use player_wgpu::{
    BufferBinding, Entries, FrameRequest, PassShader, PlanInput, Renderer, shaders_from_render,
};
use serde_json::{Value, json};

const FILL: u32 = 100;

fn pass(index: u32, writes: Vec<u32>, fill: Option<u32>, dispatch: Option<Dispatch>) -> Node {
    let block = || Block {
        size: 16,
        fields: Vec::new(),
    };
    Node::Pass(Pass {
        id: format!("pass{index}"),
        index,
        simulation: None,
        writes,
        bindings: vec![Binding {
            source: Source::Buffer { resource: 1, fill },
            levels: None,
        }],
        frame: block(),
        uniforms: block(),
        values: block(),
        dispatch,
        copy: false,
    })
}

/// A compute pass writing buffer 1, then a render pass reading it into the target,
/// both inside a loop of `iterations` when there is one.
fn plan(iterations: Option<u32>) -> Plan {
    let resources = vec![
        Resource::Transient {
            id: "domain".into(),
            size: Size::Pixels {
                width: Arg::Literal(4.0),
                height: Arg::Literal(1.0),
            },
            format: Format::Rgba16Float,
            mips: false,
        },
        Resource::Buffer {
            id: "buffer".into(),
            stride: 4,
            length: Arg::Literal(4.0),
        },
    ];
    let compute = pass(
        0,
        vec![0],
        Some(FILL),
        Some(Dispatch {
            over: DispatchOver::Write(0),
            texels: [4, 1],
            clear: 0,
        }),
    );
    let render = pass(1, vec![TARGET], None, None);
    let nodes = match iterations {
        None => vec![compute, render],
        Some(count) => vec![Node::Loop(Loop {
            id: "loop".into(),
            index: 0,
            iterations: Arg::Literal(f64::from(count)),
            max: count,
            items: Vec::new(),
            buffers: Vec::new(),
            start: Vec::new(),
            body: vec![compute, render],
            next: Vec::new(),
        })],
    };
    Plan {
        resources,
        nodes,
        loops: u32::from(iterations.is_some()),
        passes: 2,
        ..Plan::default()
    }
}

fn player(plan: Plan) -> Player {
    let program = Program {
        batch: 1,
        steps: Vec::new(),
        outputs: Vec::new(),
        lens: Vec::new(),
        sources: Vec::new(),
        repeats: 0,
        loops: Vec::new(),
        textures: Vec::new(),
        blocks: Vec::new(),
        live: Vec::new(),
        uniforms: Vec::new(),
        state_keys: Vec::new(),
        state_kinds: Vec::new(),
        frame_outputs: 0,
    };
    Player::load(plan, program).expect("the plan loads")
}

fn draw_frame(player: &mut Player) -> Vec<u32> {
    player.set_canvas(4, 1);
    let inputs = FrameInputs {
        time: 0.0,
        delta: 0.0,
        frame: 0.0,
    };
    player
        .frame(inputs, ColourSpace::Srgb, None, false)
        .expect("the frame records");
    player.commands().to_vec()
}

fn ops(words: &[u32]) -> Vec<(u32, Vec<u32>)> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < words.len() {
        let length = words[at + 1] as usize;
        out.push((words[at], words[at + 2..at + length].to_vec()));
        at += length;
    }
    out
}

fn of(commands: &[(u32, Vec<u32>)], op: u32) -> Vec<&Vec<u32>> {
    commands
        .iter()
        .filter(|(o, _)| *o == op)
        .map(|(_, f)| f)
        .collect()
}

#[test]
fn a_buffer_is_made_once_and_filled_for_each_write() {
    let mut player = player(plan(None));
    // These count the commands of the passes, so none may be left out.
    player.set_draw_all(true);
    let first = ops(&draw_frame(&mut player));
    let made = of(&first, CREATE_BUFFER);
    assert_eq!(made.len(), 1);
    let id = made[0][0];
    assert_eq!(made[0][1], 16);
    assert_eq!(of(&first, FILL_BUFFER), [&vec![id, FILL]]);
    assert_eq!(of(&first, BIND_BUFFERS), [&vec![1, id], &vec![1, id]]);

    let second = ops(&draw_frame(&mut player));
    assert!(of(&second, CREATE_BUFFER).is_empty());
    assert_eq!(of(&second, FILL_BUFFER).len(), 1);
}

#[test]
fn a_buffer_written_in_a_loop_is_pooled() {
    let mut player = player(plan(Some(3)));
    // These count the commands of the passes, so none may be left out.
    player.set_draw_all(true);
    let first = ops(&draw_frame(&mut player));
    let made = of(&first, CREATE_BUFFER).len();
    assert!(
        (1..3).contains(&made),
        "iterations share buffers: {made} made"
    );
    assert_eq!(of(&first, FILL_BUFFER).len(), 3);
    let second = ops(&draw_frame(&mut player));
    assert!(of(&second, CREATE_BUFFER).is_empty());
    assert!(of(&second, FREE_TEXTURE).is_empty());
}

fn shader(code: &str, entries: Value, write: bool) -> PassShader {
    let mut program = json!({
        "code": code,
        "frame": { "binding": 0, "size": 16 },
        "uniforms": { "binding": 1, "size": 16 },
        "frameValues": { "binding": 2, "size": 16 },
        "textures": [],
        "samplers": [],
        "buffers": [{ "binding": 4, "write": write }],
    });
    for (key, value) in entries.as_object().expect("an object") {
        program[key] = value.clone();
    }
    let kind = if write { "compute" } else { "render" };
    let render = json!({ "passes": [{ "kind": kind, "program": program }] });
    shaders_from_render(&render)
        .expect("the program parses")
        .remove(0)
}

const COMPUTE: &str = "
@group(0) @binding(3) var domain: texture_storage_2d<rgba16float, write>;
@group(0) @binding(4) var<storage, read_write> values: array<atomic<u32>>;

@compute @workgroup_size(4, 1)
fn main(@builtin(global_invocation_id) id: vec3u) {
    if id.x < 2u {
        atomicMin(&values[id.x], 51u * (id.x + 1u));
    }
    textureStore(domain, vec2u(id.x, 0u), vec4f(0.0));
}
";

const RENDER: &str = "
@group(0) @binding(4) var<storage, read> values: array<u32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(f32((i << 1u) & 2u) * 2.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) p: vec4f) -> @location(0) vec4f {
    return vec4f(f32(values[u32(p.x)]) / 255.0, 0.0, 0.0, 1.0);
}
";

/// The shaders of `plan`'s two passes.
fn shaders() -> Vec<PassShader> {
    let compute = shader(
        COMPUTE,
        json!({ "entry": "main", "storage": [{ "binding": 3, "format": "rgba16float" }] }),
        true,
    );
    let render = shader(
        RENDER,
        json!({ "vertexEntry": "vs", "fragmentEntry": "fs" }),
        false,
    );
    vec![compute, render]
}

fn request(canvas: (u32, u32)) -> FrameRequest<'static> {
    FrameRequest {
        inputs: FrameInputs {
            time: 0.0,
            delta: 0.0,
            frame: 0.0,
        },
        canvas,
        colour: ColourSpace::Srgb,
        present: None,
        exact_media: false,
        surface: None,
    }
}

#[test]
fn a_new_canvas_size_frees_the_textures_of_the_last() {
    let mut renderer = match Renderer::headless() {
        Ok(renderer) => renderer,
        Err(error) => {
            println!("SKIP: {error}");
            return;
        }
    };
    if renderer.device().generate_allocator_report().is_none() {
        println!("SKIP: the backend doesn't report its allocations");
        return;
    }
    let mut plan = plan(None);
    plan.resources[0] = Resource::Transient {
        id: "domain".into(),
        size: Size::Scale {
            scale: Arg::Literal(1.0),
            of: Base::Canvas,
        },
        format: Format::Rgba16Float,
        mips: false,
    };
    let mut compiled = renderer
        .compile(PlanInput {
            player: player(plan),
            shaders: shaders(),
            media: HashMap::new(),
            videos: HashSet::new(),
        })
        .expect("the plan compiles");
    let mut allocated = |width| {
        renderer
            .draw(&mut compiled, request((width, 256)))
            .expect("the frame draws");
        renderer
            .device()
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("the frame finishes");
        let report = renderer.device().generate_allocator_report();
        report.expect("a report").total_allocated_bytes
    };
    allocated(512);
    let before = allocated(256);
    for _ in 0..8 {
        allocated(512);
    }
    assert_eq!(allocated(256), before);
}

#[test]
fn a_compute_pass_writes_what_a_render_pass_reads() {
    let mut renderer = match Renderer::headless() {
        Ok(renderer) => renderer,
        Err(error) => {
            println!("SKIP: {error}");
            return;
        }
    };
    let shaders = shaders();
    let compute = &shaders[0];
    assert!(matches!(compute.entries, Entries::Compute { .. }));
    assert_eq!(
        compute.buffers,
        [BufferBinding {
            binding: 4,
            write: true
        }]
    );
    for iterations in [None, Some(3)] {
        let mut compiled = renderer
            .compile(PlanInput {
                player: player(plan(iterations)),
                shaders: shaders.clone(),
                media: HashMap::new(),
                videos: HashSet::new(),
            })
            .expect("the plan compiles");
        // Twice: the second frame reads the buffer and the bind groups again.
        for _ in 0..2 {
            renderer
                .draw(&mut compiled, request((4, 1)))
                .expect("the frame draws");
            let target = compiled.target().expect("a target");
            let pixels = renderer
                .read_floats(compiled.texture(target).expect("the target is made"))
                .expect("the target reads back");
            let red: Vec<u32> = pixels
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| (p[0] * 255.0).round() as u32)
                .collect();
            assert_eq!(red, [51, FILL, FILL, FILL]);
        }
    }
}
