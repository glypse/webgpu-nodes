//! Counts the operations a plan's fragment and compute shaders work out again for every pixel
//! although they depend on uniforms (and constants) alone. Run by hand:
//!
//! ```text
//! UNIFORM_WORK="fixtures/gpu/noise-time-1080p-noise-3d,fixtures/perf/demo.json" \
//!   cargo test -p shader-graph --test it uniform_work:: -- --ignored --nocapture
//! ```
//!
//! With no `UNIFORM_WORK`, every GPU fixture and the demo. `UNIFORM_WORK_TOP=<n>` lists that many
//! functions per project. The shader is read through naga: a value is `Const` (folded by any
//! compiler), `Uniform` (from a uniform block and constants), `Loop` (also from a loop counter or
//! a variable stored more than once, which is the same for every pixel but not for every
//! iteration) or `Varying`. A function is analysed for the classes of the arguments of each call.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use naga::{
    AddressSpace, Arena, Block, Expression, Function, Handle, MathFunction, Module, ShaderStage,
    Statement,
};
use shader_graph::codegen::{CodegenGraph, ShaderOptions, editable_scopes, generate_render_plan};
use shader_graph::graph::{GraphModel, GraphProject};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
enum Class {
    Const,
    Uniform,
    Loop,
    Varying,
}

use Class::{Const, Loop, Uniform, Varying};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Cheap,
    Costly,
}

fn kind_of(expression: &Expression) -> Option<Kind> {
    match expression {
        Expression::Binary { .. }
        | Expression::Unary { .. }
        | Expression::Select { .. }
        | Expression::Relational { .. }
        | Expression::As { .. } => Some(Kind::Cheap),
        Expression::Math { fun, .. } => Some(match fun {
            MathFunction::Pow
            | MathFunction::Exp
            | MathFunction::Exp2
            | MathFunction::Log
            | MathFunction::Log2
            | MathFunction::Sin
            | MathFunction::Cos
            | MathFunction::Tan
            | MathFunction::Sqrt
            | MathFunction::InverseSqrt
            | MathFunction::Asin
            | MathFunction::Acos
            | MathFunction::Atan
            | MathFunction::Atan2
            | MathFunction::Sinh
            | MathFunction::Cosh
            | MathFunction::Tanh
            | MathFunction::Normalize
            | MathFunction::Length
            | MathFunction::Distance
            | MathFunction::Inverse
            | MathFunction::Determinant => Kind::Costly,
            _ => Kind::Cheap,
        }),
        _ => None,
    }
}

/// The expressions an expression reads.
fn operands(expression: &Expression) -> Vec<Handle<Expression>> {
    match expression {
        Expression::Compose { components, .. } => components.clone(),
        Expression::Access { base, index } => vec![*base, *index],
        Expression::AccessIndex { base, .. } => vec![*base],
        Expression::Splat { value, .. } => vec![*value],
        Expression::Swizzle { vector, .. } => vec![*vector],
        Expression::Load { pointer } => vec![*pointer],
        Expression::Unary { expr, .. } => vec![*expr],
        Expression::Binary { left, right, .. } => vec![*left, *right],
        Expression::Select {
            condition,
            accept,
            reject,
        } => vec![*condition, *accept, *reject],
        Expression::Relational { argument, .. } => vec![*argument],
        Expression::Math {
            arg,
            arg1,
            arg2,
            arg3,
            ..
        } => [Some(*arg), *arg1, *arg2, *arg3]
            .into_iter()
            .flatten()
            .collect(),
        Expression::As { expr, .. } => vec![*expr],
        Expression::ArrayLength(e) => vec![*e],
        Expression::ImageSample {
            image,
            sampler,
            coordinate,
            array_index,
            offset,
            depth_ref,
            ..
        } => [
            Some(*image),
            Some(*sampler),
            Some(*coordinate),
            *array_index,
            *offset,
            *depth_ref,
        ]
        .into_iter()
        .flatten()
        .collect(),
        Expression::ImageLoad {
            image,
            coordinate,
            array_index,
            sample,
            level,
        } => [
            Some(*image),
            Some(*coordinate),
            *array_index,
            *sample,
            *level,
        ]
        .into_iter()
        .flatten()
        .collect(),
        Expression::ImageQuery { image, .. } => vec![*image],
        Expression::Derivative { expr, .. } => vec![*expr],
        _ => Vec::new(),
    }
}

struct Analysis {
    classes: Vec<Class>,
    used: Vec<bool>,
    ret: Class,
    /// The calls, with the class of each argument.
    calls: Vec<(Handle<Function>, Vec<Class>)>,
    /// Which expressions are inside a loop's body.
    in_loop: Vec<bool>,
}

struct Walk<'a> {
    module: &'a Module,
    function: &'a Function,
    args: &'a [Class],
    classes: Vec<Class>,
    locals: Vec<Class>,
    results: &'a mut dyn FnMut(Handle<Function>, Vec<Class>) -> Class,
    calls: Vec<(Handle<Function>, Vec<Class>)>,
    ret: Class,
    changed: bool,
    first: bool,
    used: Vec<bool>,
    in_loop: Vec<bool>,
}

fn local_root(function: &Function, mut pointer: Handle<Expression>) -> Option<usize> {
    loop {
        match &function.expressions[pointer] {
            Expression::LocalVariable(local) => return Some(local.index()),
            Expression::Access { base, .. } | Expression::AccessIndex { base, .. } => {
                pointer = *base;
            }
            _ => return None,
        }
    }
}

impl Walk<'_> {
    fn class(&self, h: Handle<Expression>) -> Class {
        self.classes[h.index()]
    }

    fn evaluate(&mut self) {
        let expressions: &Arena<Expression> = &self.function.expressions;
        for (h, e) in expressions.iter() {
            let from = |walk: &Self, hs: Vec<Handle<Expression>>| {
                hs.into_iter().map(|o| walk.class(o)).max().unwrap_or(Const)
            };
            let class = match e {
                Expression::Literal(_)
                | Expression::Constant(_)
                | Expression::Override(_)
                | Expression::ZeroValue(_) => Const,
                Expression::FunctionArgument(i) => self.args[*i as usize],
                Expression::GlobalVariable(g) => match self.module.global_variables[*g].space {
                    AddressSpace::Uniform => Uniform,
                    _ => Varying,
                },
                Expression::LocalVariable(_) => Const,
                Expression::Load { pointer } => match local_root(self.function, *pointer) {
                    Some(local) => self.locals[local].max(self.class(*pointer)),
                    None => self.class(*pointer),
                },
                // Set at the call.
                Expression::CallResult(_) => self.classes[h.index()],
                Expression::ImageSample { .. }
                | Expression::ImageLoad { .. }
                | Expression::ImageQuery { .. }
                | Expression::Derivative { .. }
                | Expression::AtomicResult { .. }
                | Expression::WorkGroupUniformLoadResult { .. }
                | Expression::RayQueryProceedResult
                | Expression::RayQueryGetIntersection { .. }
                | Expression::SubgroupBallotResult
                | Expression::SubgroupOperationResult { .. } => Varying,
                other => from(self, operands(other)),
            };
            self.classes[h.index()] = class;
        }
    }

    fn mark(&mut self, h: Handle<Expression>) {
        let mut stack = vec![h];
        while let Some(h) = stack.pop() {
            if std::mem::replace(&mut self.used[h.index()], true) {
                continue;
            }
            stack.extend(operands(&self.function.expressions[h]));
        }
    }

    fn block(&mut self, block: &Block, control: Class, looped: bool) {
        for statement in block {
            match statement {
                Statement::Emit(range) => {
                    for h in range.clone() {
                        self.in_loop[h.index()] = looped;
                    }
                }
                Statement::Block(inner) => self.block(inner, control, looped),
                Statement::If {
                    condition,
                    accept,
                    reject,
                } => {
                    self.mark(*condition);
                    let inner = control.max(self.class(*condition));
                    self.block(accept, inner, looped);
                    self.block(reject, inner, looped);
                }
                Statement::Switch { selector, cases } => {
                    self.mark(*selector);
                    let inner = control.max(self.class(*selector));
                    for case in cases {
                        self.block(&case.body, inner, looped);
                    }
                }
                Statement::Loop {
                    body,
                    continuing,
                    break_if,
                } => {
                    let mut exit = Const;
                    if let Some(h) = break_if {
                        self.mark(*h);
                        exit = exit.max(self.class(*h));
                    }
                    exit = exit
                        .max(self.exit_class(body))
                        .max(self.exit_class(continuing));
                    let inner = control.max(exit);
                    self.block(body, inner, true);
                    self.block(continuing, inner, true);
                }
                Statement::Return { value: Some(h) } => {
                    self.mark(*h);
                    self.ret = self.ret.max(self.class(*h)).max(control);
                }
                Statement::Store { pointer, value } => {
                    self.mark(*pointer);
                    self.mark(*value);
                    if let Some(local) = local_root(self.function, *pointer) {
                        let mut class = self.class(*value).max(control).max(Uniform);
                        if looped {
                            class = class.max(Loop);
                        }
                        // The index of an element written is part of what the variable holds.
                        let mut at = *pointer;
                        while let Expression::Access { base, index } =
                            &self.function.expressions[at]
                        {
                            class = class.max(self.class(*index));
                            at = *base;
                        }
                        if class > self.locals[local] {
                            self.locals[local] = class;
                            self.changed = true;
                        }
                    }
                }
                Statement::Call {
                    function,
                    arguments,
                    result,
                } => {
                    for a in arguments {
                        self.mark(*a);
                    }
                    let mut args: Vec<Class> = arguments.iter().map(|a| self.class(*a)).collect();
                    // The last element says whether the call is in a loop.
                    args.push(if looped { Loop } else { Const });
                    let class = (self.results)(*function, args.clone()).max(control);
                    if self.first {
                        self.calls.push((*function, args));
                    }
                    if let Some(result) = result {
                        if class != self.classes[result.index()] {
                            self.changed = true;
                        }
                        self.classes[result.index()] = class;
                        self.used[result.index()] = true;
                    }
                }
                Statement::ImageStore {
                    image,
                    coordinate,
                    array_index,
                    value,
                } => {
                    for h in [Some(*image), Some(*coordinate), *array_index, Some(*value)]
                        .into_iter()
                        .flatten()
                    {
                        self.mark(h);
                    }
                }
                _ => {}
            }
        }
    }

    /// The class of the conditions deciding whether a block leaves its loop.
    fn exit_class(&self, block: &Block) -> Class {
        let mut class = Const;
        for statement in block {
            match statement {
                Statement::If {
                    condition,
                    accept,
                    reject,
                } => {
                    if leaves(accept) || leaves(reject) {
                        class = class.max(self.class(*condition));
                    }
                    class = class
                        .max(self.exit_class(accept))
                        .max(self.exit_class(reject));
                }
                Statement::Block(inner) => class = class.max(self.exit_class(inner)),
                Statement::Switch { selector, cases } => {
                    if cases.iter().any(|c| leaves(&c.body)) {
                        class = class.max(self.class(*selector));
                    }
                    for c in cases {
                        class = class.max(self.exit_class(&c.body));
                    }
                }
                _ => {}
            }
        }
        class
    }
}

fn leaves(block: &Block) -> bool {
    block.iter().any(|s| match s {
        Statement::Break | Statement::Return { .. } | Statement::Kill => true,
        Statement::Block(b) => leaves(b),
        Statement::If { accept, reject, .. } => leaves(accept) || leaves(reject),
        _ => false,
    })
}

fn analyse(
    module: &Module,
    function: &Function,
    args: &[Class],
    results: &mut dyn FnMut(Handle<Function>, Vec<Class>) -> Class,
) -> Analysis {
    let mut walk = Walk {
        module,
        function,
        args,
        classes: vec![Const; function.expressions.len()],
        locals: vec![Const; function.local_variables.len()],
        results,
        calls: Vec::new(),
        ret: Const,
        changed: true,
        first: true,
        used: vec![false; function.expressions.len()],
        in_loop: vec![false; function.expressions.len()],
    };
    let mut rounds = 0;
    while walk.changed && rounds < 20 {
        walk.changed = false;
        walk.ret = Const;
        walk.evaluate();
        walk.block(&function.body, Const, false);
        walk.first = false;
        rounds += 1;
    }
    // A last pass for the final classes and the calls.
    walk.calls.clear();
    walk.first = true;
    walk.used.iter_mut().for_each(|u| *u = false);
    walk.evaluate();
    walk.block(&function.body, Const, false);
    Analysis {
        classes: walk.classes,
        used: walk.used,
        ret: walk.ret,
        calls: walk.calls,
        in_loop: walk.in_loop,
    }
}

#[derive(Default, Clone, Debug)]
struct Counts {
    /// Used operations, in the fragment/compute entry's call tree, counting each call.
    total: f64,
    total_costly: f64,
    /// Used operations on uniforms (and constants) alone.
    uniform: f64,
    uniform_costly: f64,
    /// Of those, the ones in no loop, which nothing but a hoist saves.
    flat: f64,
    flat_costly: f64,
    /// Of those, the ones that depend on a loop counter or variable.
    looped: f64,
    looped_costly: f64,
    /// Operations emitted and read by nothing.
    unused: f64,
    /// Operations of constants alone, which any compiler folds.
    constant: f64,
    functions: BTreeMap<String, (f64, f64)>,
}

impl Counts {
    fn add(&mut self, other: &Counts) {
        self.total += other.total;
        self.total_costly += other.total_costly;
        self.uniform += other.uniform;
        self.uniform_costly += other.uniform_costly;
        self.flat += other.flat;
        self.flat_costly += other.flat_costly;
        self.looped += other.looped;
        self.looped_costly += other.looped_costly;
        self.unused += other.unused;
        self.constant += other.constant;
        for (name, (n, c)) in &other.functions {
            let entry = self.functions.entry(name.clone()).or_default();
            entry.0 += n;
            entry.1 += c;
        }
    }
}

struct Tree<'a> {
    module: &'a Module,
    memo: HashMap<(usize, Vec<Class>), (Class, Counts)>,
    /// Whether to analyse a function once, for the join of its calls, instead of for each call.
    joined: Option<HashMap<usize, Vec<Class>>>,
}

impl Tree<'_> {
    fn visit(&mut self, f: Handle<Function>, args: Vec<Class>) -> (Class, Counts) {
        let args = match &self.joined {
            Some(joined) => joined.get(&f.index()).cloned().unwrap_or(args),
            None => args,
        };
        let key = (f.index(), args.clone());
        if let Some(known) = self.memo.get(&key) {
            return known.clone();
        }
        let module = self.module;
        let function = &module.functions[f];
        self.visit_function(module, function, key, &args)
    }

    fn visit_function(
        &mut self,
        module: &Module,
        function: &Function,
        key: (usize, Vec<Class>),
        args: &[Class],
    ) -> (Class, Counts) {
        let analysis = analyse(module, function, args, &mut |f, a| self.visit(f, a).0);
        let calls = analysis.calls.clone();
        let mut counts = Counts::default();
        for (h, e) in function.expressions.iter() {
            let Some(kind) = kind_of(e) else { continue };
            let costly = f64::from(u8::from(kind == Kind::Costly));
            let class = analysis.classes[h.index()];
            if !analysis.used[h.index()] {
                counts.unused += 1.0;
                if std::env::var_os("UNIFORM_WORK_UNUSED").is_some() {
                    let name = function.name.clone().unwrap_or_else(|| "?".into());
                    counts
                        .functions
                        .entry(format!("{name} [unused]"))
                        .or_default()
                        .0 += 1.0;
                }
                continue;
            }
            counts.total += 1.0;
            counts.total_costly += costly;
            let looped = args.last() == Some(&Loop) || analysis.in_loop[h.index()];
            match class {
                Const => counts.constant += 1.0,
                Uniform | Loop => {
                    if class == Uniform && !looped {
                        counts.flat += 1.0;
                        counts.flat_costly += costly;
                    }
                    counts.uniform += 1.0;
                    counts.uniform_costly += costly;
                    let name = function.name.clone().unwrap_or_else(|| "?".into());
                    let entry = counts
                        .functions
                        .entry(if class == Loop {
                            format!("{name} [loop]")
                        } else {
                            name
                        })
                        .or_default();
                    entry.0 += 1.0;
                    entry.1 += costly;
                    if class == Loop {
                        counts.looped += 1.0;
                        counts.looped_costly += costly;
                    }
                }
                Varying => {}
            }
        }
        for (f, a) in calls {
            let (_, inner) = self.visit(f, a);
            counts.add(&inner);
        }
        let result = (analysis.ret, counts);
        self.memo.insert(key, result.clone());
        result
    }
}

/// The function each call reaches, with the join of the classes it is given.
fn join_calls(module: &Module) -> HashMap<usize, Vec<Class>> {
    let mut joined: HashMap<usize, Vec<Class>> = HashMap::new();
    let mut tree = Tree {
        module,
        memo: HashMap::new(),
        joined: None,
    };
    let mut seen: Vec<(usize, Vec<Class>)> = Vec::new();
    for _ in 0..8 {
        let before = joined.clone();
        seen.clear();
        for entry in &module.entry_points {
            let mut args = vec![Varying; entry.function.arguments.len()];
            args.push(Const);
            collect(module, &entry.function, &args, &mut joined, &mut tree);
        }
        if joined == before {
            break;
        }
        tree.joined = Some(joined.clone());
        tree.memo.clear();
    }
    joined
}

fn collect(
    module: &Module,
    function: &Function,
    args: &[Class],
    joined: &mut HashMap<usize, Vec<Class>>,
    tree: &mut Tree<'_>,
) {
    let mut results = |f: Handle<Function>, a: Vec<Class>| -> Class { tree.visit(f, a).0 };
    let analysis = analyse(module, function, args, &mut results);
    for (f, a) in analysis.calls {
        let entry = joined
            .entry(f.index())
            .or_insert_with(|| vec![Const; a.len()]);
        for (slot, class) in entry.iter_mut().zip(&a) {
            *slot = (*slot).max(*class);
        }
        collect(module, &module.functions[f], &entry.clone(), joined, tree);
    }
}

fn count_program(code: &str, per_function: bool) -> Option<Counts> {
    let module = naga::front::wgsl::parse_str(code).ok()?;
    let mut total = Counts::default();
    let joined = per_function.then(|| join_calls(&module));
    for entry in &module.entry_points {
        if !matches!(entry.stage, ShaderStage::Fragment | ShaderStage::Compute) {
            continue;
        }
        let mut tree = Tree {
            module: &module,
            memo: HashMap::new(),
            joined: joined.clone(),
        };
        let mut args = vec![Varying; entry.function.arguments.len()];
        args.push(Const);
        let key = (usize::MAX, args.clone());
        let (_, counts) = tree.visit_function(&module, &entry.function, key, &args);
        total.add(&counts);
    }
    Some(total)
}

fn project_counts(path: &Path, per_function: bool) -> Option<Counts> {
    let json = std::fs::read_to_string(path).ok()?;
    let model = GraphModel::new(GraphProject::from_json(&json).ok()?);
    let options = ShaderOptions {
        no_folding: false,
        no_hoisting: false,
        glsl: false,
        interface_only: false,
        uniform_scopes: editable_scopes(model.project()),
    };
    let graph = CodegenGraph {
        project: model.project(),
        resolver: model.resolver(),
    };
    let plan = generate_render_plan(graph, &options).ok()?;
    let mut total = Counts::default();
    for (i, pass) in plan.flat_passes().into_iter().enumerate() {
        if let Ok(dir) = std::env::var("UNIFORM_WORK_DUMP") {
            let name = path
                .parent()
                .and_then(|p| p.file_name())
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            std::fs::create_dir_all(&dir).expect("the folder");
            if !per_function {
                std::fs::write(format!("{dir}/{name}-{i}.wgsl"), pass.program.code())
                    .expect("written");
            }
        }
        if let Some(counts) = count_program(pass.program.code(), per_function) {
            total.add(&counts);
        }
    }
    Some(total)
}

/// A function's name without the hash of its definition and the copy number.
fn strip(name: &str) -> String {
    let (base, loop_) = name
        .split_once(" [loop]")
        .map_or((name, ""), |(b, _)| (b, " [loop]"));
    let mut parts: Vec<&str> = base.split('_').collect();
    while parts
        .last()
        .is_some_and(|p| p.chars().all(|c| c.is_ascii_digit()))
        && parts.len() > 1
    {
        parts.pop();
    }
    if parts
        .last()
        .is_some_and(|p| p.len() == 16 && p.chars().all(|c| c.is_ascii_hexdigit()))
    {
        parts.pop();
    }
    format!("{}{loop_}", parts.join("_"))
}

fn projects() -> Vec<PathBuf> {
    if let Ok(list) = std::env::var("UNIFORM_WORK") {
        return list
            .split(',')
            .map(|p| {
                let p = repo_root().join(p);
                if p.is_dir() {
                    p.join("project.json")
                } else {
                    p
                }
            })
            .collect();
    }
    let mut out = vec![repo_root().join("fixtures/perf/demo.json")];
    let mut dirs: Vec<_> = std::fs::read_dir(repo_root().join("fixtures/gpu"))
        .expect("the fixtures are there")
        .filter_map(Result::ok)
        .map(|e| e.path().join("project.json"))
        .collect();
    dirs.sort();
    out.extend(dirs);
    out
}

#[test]
#[ignore = "a measurement, run by hand"]
fn operations_that_are_the_same_for_every_pixel() {
    let top: usize = std::env::var("UNIFORM_WORK_TOP")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    println!(
        "| project | ops | costly | uniform | costly | flat | flat costly | loop | const | uniform (per function) |"
    );
    let mut sum = Counts::default();
    let mut rows = Vec::new();
    let mut by_name: BTreeMap<String, (f64, f64, usize)> = BTreeMap::new();
    for path in projects() {
        let name = path.parent().and_then(|p| p.file_name()).map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let name = if name == "perf" {
            "demo".to_owned()
        } else {
            name
        };
        let Some(per_call) = project_counts(&path, false) else {
            println!("| {name} | (does not generate) |");
            continue;
        };
        let per_function = project_counts(&path, true).map_or(f64::NAN, |c| c.uniform);
        println!(
            "| {name} | {} | {} | {} | {} | {} | {} | {} | {} | {per_function} |",
            per_call.total,
            per_call.total_costly,
            per_call.uniform,
            per_call.uniform_costly,
            per_call.flat,
            per_call.flat_costly,
            per_call.looped,
            per_call.constant
        );
        if top > 0 {
            let mut functions: Vec<_> = per_call.functions.iter().collect();
            functions.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
            for (function, (n, costly)) in functions.into_iter().take(top) {
                println!("    {function}: {n} ({costly} costly)");
            }
        }
        sum.add(&per_call);
        for (function, (n, costly)) in &per_call.functions {
            let entry = by_name.entry(strip(function)).or_insert((0.0, 0.0, 0));
            entry.0 += n;
            entry.1 += costly;
            entry.2 += 1;
        }
        rows.push((name, per_call.flat + per_call.looped, per_call.flat_costly));
    }
    println!(
        "total: ops {} costly {} uniform {} costly {} flat {} costly {} loop {} unused {} const {}",
        sum.total,
        sum.total_costly,
        sum.uniform,
        sum.uniform_costly,
        sum.flat,
        sum.flat_costly,
        sum.looped,
        sum.unused,
        sum.constant
    );
    let mut names: Vec<_> = by_name.iter().collect();
    names.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
    for (name, (n, costly, projects)) in names.into_iter().take(60) {
        println!("by function: {name}: {n} ({costly} costly) in {projects} projects");
    }
    rows.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (name, n, costly) in rows.iter().take(15) {
        println!("top: {name} {n} ({costly} costly)");
    }
}
