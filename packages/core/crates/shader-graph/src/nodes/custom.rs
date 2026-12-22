//! The Custom WGSL node: user-written code over sockets of its own.

use std::collections::BTreeSet;

use crate::types::{
    CustomSockets, HandleDef, NodeCategory, NodeData, NodeDescriptor, NodeInputDef, NodeOutputDef,
    NodeWidget, SamplerAddress, SamplerFilter, WgslCtx, WgslType,
};

pub const CUSTOM_WGSL: &str = "custom-wgsl";

pub fn default_sockets() -> CustomSockets {
    CustomSockets {
        inputs: vec![HandleDef::new("uv", "uv", WgslType::Vec2f)],
        outputs: vec![HandleDef::new("color", "color", WgslType::Vec3f)],
    }
}

pub const DEFAULT_CODE: &str = "color = vec3f(uv, 0.5);";

/// The name of the function a Custom WGSL node's code is defined as, given the node's variable name.
pub fn custom_function_name(var_name: &str) -> String {
    format!("custom_{var_name}")
}

/// The samplers a Custom WGSL body can name, passed to its function when it does.
const SAMPLERS: [(&str, SamplerFilter); 2] = [
    ("linear_clamp", SamplerFilter::Linear),
    ("nearest_clamp", SamplerFilter::Nearest),
];

/// Prefixes of names generated code declares; socket labels and module code can't take them.
const GENERATED_PREFIXES: [&str; 5] = ["runtime_", "v_", "h_", "u_", "custom_"];

/// WGSL words a socket can't be named, as they'd clash with the language.
const RESERVED: &[&str] = &[
    "alias",
    "bitcast",
    "bool",
    "break",
    "case",
    "const",
    "const_assert",
    "continue",
    "continuing",
    "default",
    "diagnostic",
    "discard",
    "else",
    "enable",
    "f16",
    "f32",
    "false",
    "fn",
    "for",
    "i32",
    "if",
    "let",
    "loop",
    "override",
    "requires",
    "return",
    "struct",
    "switch",
    "true",
    "u32",
    "var",
    "while",
];

/// Whether `name` can name a socket: a WGSL identifier (no leading `__`, which
/// WGSL reserves) that isn't a keyword, a type, a sampler a body can use, or
/// generated.
pub fn is_socket_name(name: &str) -> bool {
    let mut chars = name.chars();
    let starts = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    let valid = starts && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    valid
        && name != "_"
        && !name.starts_with("__")
        && !RESERVED.contains(&name)
        && !SAMPLERS.iter().any(|(s, _)| *s == name)
        && !is_generated(name)
        && !is_vector_or_matrix_name(name)
}

fn is_generated(name: &str) -> bool {
    GENERATED_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// `vec2`..`vec4` and `mat2x2`..`mat4x4`, optionally suffixed `f`, `h`, `i` or `u`.
fn is_vector_or_matrix_name(name: &str) -> bool {
    let suffixless = name.strip_suffix(['f', 'h', 'i', 'u']).unwrap_or(name);
    let dims = |rest: &str| rest.len() == 1 && matches!(rest, "2" | "3" | "4");
    if let Some(rest) = suffixless.strip_prefix("vec") {
        return dims(rest);
    }
    suffixless.strip_prefix("mat").is_some_and(|rest| {
        rest.split_once('x')
            .is_some_and(|(c, r)| dims(c) && dims(r))
    })
}

/// Whether every socket has a name of its own that WGSL accepts. Labels are
/// written into the shader as they are, so a file can't be trusted to have them.
pub fn has_valid_socket_names(sockets: &CustomSockets) -> bool {
    let labels: Vec<&str> = sockets
        .inputs
        .iter()
        .chain(&sockets.outputs)
        .map(|s| s.label.as_str())
        .collect();
    labels.iter().all(|l| is_socket_name(l))
        && labels.iter().collect::<BTreeSet<_>>().len() == labels.len()
}

pub fn custom_sockets(data: &NodeData) -> CustomSockets {
    data.sockets.clone().unwrap_or_else(default_sockets)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Token<'a> {
    Word(&'a str),
    Punct(char),
}

/// The words and punctuation of WGSL text, comments left out.
fn tokens(text: &str) -> Vec<Token<'_>> {
    let mut out = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        let Some(next) = rest.chars().next() else {
            return out;
        };
        if let Some(after) = rest.strip_prefix("//") {
            rest = after.split_once('\n').map_or("", |(_, r)| r);
        } else if let Some(after) = rest.strip_prefix("/*") {
            rest = after.split_once("*/").map_or("", |(_, r)| r);
        } else if next.is_ascii_alphanumeric() || next == '_' {
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            out.push(Token::Word(&rest[..end]));
            rest = &rest[end..];
        } else {
            out.push(Token::Punct(next));
            rest = &rest[next.len_utf8()..];
        }
    }
}

/// What module code declares at its top level, and whether it declares workgroup memory anywhere.
struct ModuleItems {
    names: Vec<String>,
    workgroup: bool,
}

fn module_items(module: &str) -> ModuleItems {
    let toks = tokens(module);
    let word = |t: Option<&Token>| match t {
        Some(Token::Word(w)) => Some((*w).to_owned()),
        _ => None,
    };
    let mut names = Vec::new();
    let mut workgroup = false;
    let mut depth = 0usize;
    let mut i = 0;
    while i < toks.len() {
        match toks[i] {
            Token::Punct('{') => depth += 1,
            Token::Punct('}') => depth = depth.saturating_sub(1),
            Token::Word("var") => {
                let mut j = i + 1;
                if toks.get(j) == Some(&Token::Punct('<')) {
                    workgroup |= word(toks.get(j + 1)).as_deref() == Some("workgroup");
                    while j < toks.len() && toks[j] != Token::Punct('>') {
                        j += 1;
                    }
                    j += 1;
                }
                if depth == 0 {
                    names.extend(word(toks.get(j)));
                }
            }
            Token::Word(kw)
                if depth == 0 && matches!(kw, "fn" | "const" | "override" | "struct" | "alias") =>
            {
                names.extend(word(toks.get(i + 1)));
            }
            _ => {}
        }
        i += 1;
    }
    ModuleItems { names, workgroup }
}

/// Whether a Custom WGSL body or module names `name` as a word of its own.
fn mentions(text: &str, name: &str) -> bool {
    tokens(text).contains(&Token::Word(name))
}

/// The names module code declares at its top level, or why the code can't be
/// used: workgroup memory outside a compute zone, or a name generated code uses.
pub fn check_module(module: &str, in_compute_zone: bool) -> Result<Vec<String>, String> {
    let items = module_items(module);
    if items.workgroup && !in_compute_zone {
        return Err(
            "its module code declares workgroup memory, which only a compute zone can use"
                .to_owned(),
        );
    }
    if let Some(name) = items.names.iter().find(|n| is_generated(n)) {
        return Err(format!(
            "its module code declares {name}, a name generated code uses"
        ));
    }
    Ok(items.names)
}

/// The parameter type a socket's function takes: a texture as a `texture_2d<f32>`.
fn parameter_type(ty: WgslType) -> String {
    if ty.is_texture() {
        "texture_2d<f32>".to_owned()
    } else {
        ty.wgsl_name()
    }
}

/// The function custom code compiles to: its inputs and `given` (more parameters, as
/// `name: type`) are parameters, its outputs variables (zero until the code sets them)
/// returned together. With no output it returns nothing.
pub fn custom_function(
    name: &str,
    sockets: &CustomSockets,
    given: &[String],
    code: &str,
) -> String {
    let decl = |s: &HandleDef| format!("{}: {}", s.label, parameter_type(s.ty));
    let struct_name = format!("{name}_outputs");
    let returns = !sockets.outputs.is_empty();
    let mut lines = Vec::new();
    // WGSL has no empty struct.
    if returns {
        lines.push(format!("struct {struct_name} {{"));
        lines.extend(
            sockets
                .outputs
                .iter()
                .map(|s| format!("  {}: {},", s.label, s.ty.wgsl_name())),
        );
        lines.push("}".to_owned());
        lines.push(String::new());
    }
    let mut params: Vec<String> = sockets.inputs.iter().map(decl).collect();
    params.extend_from_slice(given);
    let result = if returns {
        format!(" -> {struct_name}")
    } else {
        String::new()
    };
    lines.push(format!("fn {name}({}){result} {{", params.join(", ")));
    lines.extend(
        sockets
            .outputs
            .iter()
            .map(|s| format!("  var {};", decl(s))),
    );
    lines.extend(code.split('\n').map(|l| format!("  {l}")));
    if returns {
        let labels: Vec<&str> = sockets.outputs.iter().map(|s| s.label.as_str()).collect();
        lines.push(format!("  return {struct_name}({});", labels.join(", ")));
    }
    lines.push("}".to_owned());
    lines.join("\n")
}

/// A free label for a new socket.
pub fn new_socket_label(sockets: &CustomSockets, input: bool) -> String {
    let taken: BTreeSet<&str> = sockets
        .inputs
        .iter()
        .chain(&sockets.outputs)
        .map(|s| s.label.as_str())
        .collect();
    let base = if input { "input" } else { "output" };
    if !taken.contains(base) {
        return base.to_owned();
    }
    (2u32..)
        .map(|n| format!("{base}{n}"))
        .find(|n| !taken.contains(n.as_str()))
        .unwrap_or_else(|| base.to_owned())
}

/// The variable a Custom WGSL output's value is bound to: the node's own when it has one output.
fn output_variable(ctx: &WgslCtx<'_>, socket: &HandleDef, single: bool) -> String {
    if single {
        return ctx.var_name.clone();
    }
    ctx.output_vars
        .get(&socket.id)
        .cloned()
        .unwrap_or_else(|| format!("{}_{}", ctx.var_name, socket.label))
}

/// A Custom WGSL node, whose sockets are its own (`data.sockets`).
pub fn build_custom_wgsl_descriptor(data: &NodeData) -> NodeDescriptor {
    let sockets = custom_sockets(data);
    let defaults = NodeData {
        code: Some(DEFAULT_CODE.to_owned()),
        sockets: Some(default_sockets()),
        ..Default::default()
    };
    let mut d = NodeDescriptor::new(CUSTOM_WGSL, "Custom WGSL", NodeCategory::Misc)
        .aliases(&[
            "Code",
            "Script",
            "Expression",
            "Custom Function",
            "Shader Code",
        ])
        .static_outputs()
        .inputs(
            sockets
                .inputs
                .iter()
                .map(|s| NodeInputDef::new(s.id.clone(), s.label.clone(), &[s.ty]))
                .collect(),
        )
        .outputs(
            sockets
                .outputs
                .iter()
                .map(|s| NodeOutputDef::new(s.id.clone(), s.label.clone(), s.ty))
                .collect(),
        )
        .defaults(defaults)
        .wgsl(move |ctx| custom_statements(ctx, &sockets));
    d.widget = Some(NodeWidget::Code);
    d
}

/// The statements of a Custom WGSL node: its module code declared, its function
/// called with its inputs. A node whose module is refused gives its outputs zero.
fn custom_statements(ctx: &mut WgslCtx<'_>, sockets: &CustomSockets) -> Vec<String> {
    if sockets.outputs.is_empty() {
        return Vec::new();
    }
    let single = sockets.outputs.len() == 1;
    let Some(call) = custom_call(ctx, sockets, Vec::new()) else {
        return sockets
            .outputs
            .iter()
            .map(|s| format!("let {} = {};", output_variable(ctx, s, single), s.ty.zero()))
            .collect();
    };
    if let [only] = sockets.outputs.as_slice() {
        return vec![format!("let {} = {call}.{};", ctx.var_name, only.label)];
    }
    let mut lines = vec![format!("let {} = {call};", ctx.var_name)];
    lines.extend(sockets.outputs.iter().map(|s| {
        format!(
            "let {} = {}.{};",
            output_variable(ctx, s, false),
            ctx.var_name,
            s.label
        )
    }));
    lines
}

/// The call of a node's own code, its module code and function declared. `given` is
/// what the code can name besides its sockets, as (name, type, value); like the
/// samplers, it's passed when the code names it. `None` when the module is refused.
pub(super) fn custom_call(
    ctx: &mut WgslCtx<'_>,
    sockets: &CustomSockets,
    mut given: Vec<(&'static str, &'static str, String)>,
) -> Option<String> {
    let module = ctx.data.module.clone().unwrap_or_default();
    let code = ctx.data.code.clone().unwrap_or_default();
    let declared = check_module(&module, ctx.workgroup.is_some())
        .and_then(|names| ctx.module_scope(&module, &names));
    if let Err(reason) = declared {
        ctx.refuse(reason);
        return None;
    }
    for (name, filter) in SAMPLERS {
        if mentions(&code, name) {
            given.push((name, "sampler", ctx.sampler(filter, SamplerAddress::Clamp)));
        }
    }
    given.retain(|(name, ..)| mentions(&code, name));
    let params: Vec<String> = given
        .iter()
        .map(|(name, ty, _)| format!("{name}: {ty}"))
        .collect();
    let name = custom_function_name(&ctx.var_name);
    let source = custom_function(&name, sockets, &params, &code);
    let name = ctx.define_fn(&name, &source);
    let inputs: Vec<String> = sockets
        .inputs
        .iter()
        .map(|s| ctx.promote_input(&s.id))
        .collect();
    let args: Vec<String> = inputs
        .into_iter()
        .chain(given.into_iter().map(|(.., value)| value))
        .collect();
    Some(format!("{name}({})", args.join(", ")))
}
