//! Helpers for building graphs and checking what they generate.

use std::cell::RefCell;

use crate::codegen::{Program, ShaderOptions};
use crate::frame::{
    FrameEnv, FrameProgram, FrameRef, frame_source_values, locate_value, loop_bodies, lower_frame,
};
use crate::graph::{Connection, FRAG_OUTPUT, GraphModel, Point};
use crate::nodes::CUSTOM_WGSL;
use crate::nodes::cpu::Lanes;
use crate::passes::FrameArg;
use crate::types::Value;
use crate::types::{CustomSockets, HandleDef, InputValue, NodeData, WgslType};
use frame_ir::{Program as FrameIrProgram, Run};

/// A model with helpers to build a graph tersely.
#[derive(Default)]
pub struct TestGraph {
    pub model: GraphModel,
}

impl TestGraph {
    pub fn new() -> Self {
        Self {
            model: GraphModel::default(),
        }
    }

    pub fn output(&self) -> String {
        self.model
            .root()
            .nodes()
            .iter()
            .find(|n| n.is(FRAG_OUTPUT))
            .expect("the root has an output")
            .id
            .clone()
    }

    pub fn add(&mut self, node_type: &str) -> String {
        self.model
            .add_node(node_type, Point::default())
            .unwrap_or_else(|| panic!("adds {node_type}"))
    }

    pub fn set(&mut self, node: &str, input: &str, value: impl Into<InputValue>) -> &mut Self {
        self.model.set_input_value(node, input, Some(value.into()));
        self
    }

    pub fn force_type(&mut self, node: &str, ty: WgslType) -> &mut Self {
        self.model.set_node_type(node, Some(ty));
        self
    }

    /// Link `from.output` to `to.input`, which must be valid.
    pub fn link(&mut self, from: (&str, &str), to: (&str, &str)) -> &mut Self {
        let c = Connection::new(from.0, from.1, to.0, to.1);
        assert!(self.model.is_valid_connection(&c), "invalid link {c:?}");
        assert!(self.model.connect(c));
        self
    }

    /// A Custom WGSL node whose `value` is a float that differs per pixel (the
    /// pixel's x coordinate), so what it feeds is computed in the shader.
    pub fn per_pixel(&mut self) -> String {
        let uv = self.add("uv");
        let pixel = self.add(CUSTOM_WGSL);
        self.model.update_node_data(&pixel, |d: &mut NodeData| {
            d.code = Some("value = uv.x;".to_owned());
            d.sockets = Some(CustomSockets {
                inputs: vec![HandleDef::new("uv", "uv", WgslType::Vec2f)],
                outputs: vec![HandleDef::new("value", "value", WgslType::F32)],
            });
        });
        self.link((&uv, "uv"), (&pixel, "uv"));
        pixel
    }

    /// An output of a node, computed on the CPU.
    pub fn eval(&self, node: &str, handle: &str) -> Vec<f64> {
        crate::evaluate::evaluate(&self.model, node, handle).expect("evaluates")
    }

    pub fn program(&self) -> Program {
        self.model.generate().expect("generates")
    }

    /// The program with literal inputs written as they are, not folded.
    pub fn literal_program(&self) -> Program {
        self.model
            .generate_with(&ShaderOptions {
                no_folding: true,
                no_hoisting: false,
                ..ShaderOptions::default()
            })
            .expect("generates")
    }

    /// The program with literal inputs folded and nothing hoisted to the frame
    /// program, so every node is in the shader.
    pub fn folded_program(&self) -> Program {
        self.model
            .generate_with(&ShaderOptions {
                no_hoisting: true,
                ..ShaderOptions::default()
            })
            .expect("generates")
    }

    /// The WGSL of `folded_program`, validated by naga.
    pub fn folded_wgsl(&self) -> String {
        let code = self.folded_program().program.code;
        validate_wgsl(&code);
        code
    }

    /// The program's WGSL, validated by naga.
    pub fn wgsl(&self) -> String {
        let code = self.program().program.code;
        validate_wgsl(&code);
        code
    }
}

/// Panics with the diagnostics if `code` isn't valid WGSL.
pub fn validate_wgsl(code: &str) {
    let module = naga::front::wgsl::parse_str(code)
        .unwrap_or_else(|e| panic!("{}\n{code}", e.emit_to_string(code)));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap_or_else(|e| panic!("{e:?}\n{code}"));
}

/// Validates a compute program's module with naga, and checks that `entry` is one of its compute entry points.
pub fn validate_compute(code: &str, entry: &str) {
    validate_wgsl(code);
    let module = naga::front::wgsl::parse_str(code).expect("the module parses");
    assert!(
        module
            .entry_points
            .iter()
            .any(|e| e.name == entry && e.stage == naga::ShaderStage::Compute),
        "{entry} is a compute entry point\n{code}"
    );
}

/// The values of a frame program in one environment, read through its
/// compiled form.
pub struct CompiledValues<'p> {
    program: std::marker::PhantomData<&'p FrameProgram>,
    compiled: FrameIrProgram,
    sources: Vec<Lanes>,
    run: RefCell<Run>,
}

impl<'p> CompiledValues<'p> {
    pub fn new(program: &'p FrameProgram, env: FrameEnv<'_>) -> Self {
        let compiled = lower_frame(program, &loop_bodies(program)).expect("the program compiles");
        let sources = frame_source_values(&compiled, &env);
        let run = RefCell::new(compiled.run_state());
        Self {
            program: std::marker::PhantomData,
            compiled,
            sources,
            run,
        }
    }

    /// The value of an output outside loops, with its components when it has a component.
    pub fn value(&self, reference: &FrameRef) -> Value {
        let place = locate_value(&self.compiled, reference)
            .expect("the reference is a value outside loops");
        let mut value = Vec::new();
        let done = self.compiled.run(
            &mut self.run.borrow_mut(),
            &self.sources,
            true,
            &self.compiled.schedule(&[place]),
            |_, v| value = v.to_vec(),
        );
        assert!(done, "a value has more components than a register holds");
        value
    }

    pub fn arg(&self, arg: &FrameArg) -> f64 {
        match arg {
            FrameArg::Literal(n) => *n,
            FrameArg::Frame(reference) => self.value(reference).first().copied().unwrap_or(0.0),
        }
    }
}

/// The values of a frame program's outputs `refs`, flattened, one f32 per
/// component, in one environment.
pub fn evaluate_frame(program: &FrameProgram, env: FrameEnv<'_>, refs: &[FrameRef]) -> Vec<f32> {
    let values = CompiledValues::new(program, env);
    refs.iter()
        .flat_map(|r| values.value(r))
        .map(|v| v as f32)
        .collect()
}
