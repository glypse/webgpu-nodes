//! The script host: a QuickJS runtime with the facade loaded from the embedded
//! sources, the builder as a native class with the methods the WebAssembly
//! binding has, and two globals, `apply` and `console`. Nothing else is
//! reachable from a script: no files, no network, and no import but the facade,
//! within a time and a memory limit.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use group_builder::describe::{CallError, Describer, failure, failure_json};
use rquickjs::class::Trace;
use rquickjs::function::{Func, Rest};
use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::module::Declared;
use rquickjs::{
    CatchResultExt, CaughtError, Class, Context, Ctx, Exception, JsLifetime, Module, Object,
    Runtime, Value,
};
use serde_json::{Value as Json, json};

use super::embedded::{BACKEND_FILE, FACADE, FACADE_FILE};
use code_tools::strip::{self, Stripped};

/// The longest a script may run before it is stopped.
pub const TIME_LIMIT: Duration = Duration::from_secs(5);
/// The most memory a script may hold.
const MEMORY_LIMIT: usize = 64 << 20;
/// The name the script is declared under, for its error positions.
pub const SCRIPT: &str = "script.ts";
/// Where the host puts the builder while the facade loads; the backend module
/// takes it from there and removes it before any script code runs.
const BACKEND_GLOBAL: &str = "__webgpuNodesGroupsBackend";
/// Appended to the backend module: it hands the builder to the facade.
const BACKEND_HOOK: &str = "\nsetGroupsBackend(globalThis.__webgpuNodesGroupsBackend);\ndelete globalThis.__webgpuNodesGroupsBackend;\n";

/// A group the script finished: its id and label.
#[derive(Clone, Debug)]
pub struct Group {
    pub id: String,
    pub label: String,
}

/// What a run leaves behind, whether or not it succeeded.
#[derive(Default)]
pub struct Recorded {
    /// The batch the run queues: one `importGroups` per finished group, and
    /// the commands given to `apply`, in the order the script made them.
    pub ops: Vec<Json>,
    pub groups: Vec<Group>,
    /// The builder's warnings, one line each.
    pub warnings: Vec<String>,
    pub logs: Vec<String>,
    /// The script position (generated line and column) of each builder call,
    /// by the call's index in the describer.
    call_positions: Vec<Option<(u32, u32)>>,
    /// The position of the call the builder rejected at `finish`, if any.
    failure_position: Option<(u32, u32)>,
}

/// The state of a run, kept in the QuickJS context.
#[derive(JsLifetime, Default)]
pub struct Host(RefCell<Recorded>);

/// The run's outcome: what it recorded and, when the script failed, why.
pub struct Run {
    pub recorded: Recorded,
    pub error: Option<ScriptError>,
}

/// A script's failure: the message and, when there is one, the script's line.
#[derive(Debug, PartialEq)]
pub struct ScriptError {
    pub message: String,
    pub line: Option<u32>,
}

/// Runs `source` as the script module. Nothing is applied here: the caller
/// applies `recorded.ops` when the run succeeded.
pub fn execute(source: &str) -> Run {
    let script = match strip::strip(SCRIPT, source) {
        Ok(script) => script,
        Err(error) => {
            return Run {
                recorded: Recorded::default(),
                error: Some(ScriptError {
                    message: format!("the script doesn't parse: {}", error.message),
                    line: error.line,
                }),
            };
        }
    };
    match runtime(&script) {
        Ok(run) => run,
        Err(message) => Run {
            recorded: Recorded::default(),
            error: Some(ScriptError {
                message: format!("the script host failed to start: {message}"),
                line: None,
            }),
        },
    }
}

fn runtime(script: &Stripped) -> Result<Run, String> {
    let runtime = Runtime::new().map_err(|e| e.to_string())?;
    runtime.set_memory_limit(MEMORY_LIMIT);
    let deadline = Instant::now() + TIME_LIMIT;
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() >= deadline)));
    runtime.set_loader(Modules, Modules);
    let context = Context::full(&runtime).map_err(|e| e.to_string())?;
    let (recorded, error) = context.with(|ctx| match evaluate(&ctx, script) {
        Ok(error) => (take_recorded(&ctx), error),
        Err(error) => (
            take_recorded(&ctx),
            Some(ScriptError {
                message: format!("the script host failed: {error}"),
                line: None,
            }),
        ),
    });
    Ok(Run { recorded, error })
}

/// Sets up the host in `ctx` and runs the script. The error is the script's own.
fn evaluate(ctx: &Ctx<'_>, script: &Stripped) -> rquickjs::Result<Option<ScriptError>> {
    ctx.store_userdata(Host::default())
        .map_err(|_| Exception::throw_message(ctx, "the host state was set twice"))?;
    let globals = ctx.globals();
    globals.set(BACKEND_GLOBAL, backend(ctx)?)?;
    globals.set("apply", Func::from(apply))?;
    globals.set("console", console(ctx)?)?;

    let outcome = Module::declare(ctx.clone(), SCRIPT, script.code.clone())
        .and_then(Module::eval)
        .and_then(|(_, promise)| promise.finish::<()>());
    let failure_position = ctx
        .userdata::<Host>()
        .and_then(|host| host.0.borrow().failure_position);
    Ok(match outcome.catch(ctx) {
        Ok(()) => None,
        Err(caught) => Some(describe(caught, script, failure_position)),
    })
}

fn take_recorded(ctx: &Ctx<'_>) -> Recorded {
    ctx.userdata::<Host>()
        .map(|host| std::mem::take(&mut *host.0.borrow_mut()))
        .unwrap_or_default()
}

/// The builder the facade drives: the class and the standard library listing.
fn backend<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<Object<'js>> {
    let backend = Object::new(ctx.clone())?;
    Class::<GroupBuilderHandle>::define(&backend)?;
    backend.set("standardLibrary", Func::from(standard_library))?;
    Ok(backend)
}

fn standard_library() -> String {
    serde_json::to_string(&shader_graph::graph::static_data::standard_library_json())
        .unwrap_or_else(|_| "[]".to_owned())
}

fn console<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<Object<'js>> {
    let console = Object::new(ctx.clone())?;
    console.set("log", Func::from(log))?;
    console.set("info", Func::from(log))?;
    console.set("debug", Func::from(log))?;
    console.set("warn", Func::from(warn))?;
    console.set("error", Func::from(warn))?;
    Ok(console)
}

fn log<'js>(ctx: Ctx<'js>, values: Rest<Value<'js>>) -> rquickjs::Result<()> {
    record_log(&ctx, "", values.0)
}

fn warn<'js>(ctx: Ctx<'js>, values: Rest<Value<'js>>) -> rquickjs::Result<()> {
    record_log(&ctx, "warning: ", values.0)
}

fn record_log<'js>(ctx: &Ctx<'js>, prefix: &str, values: Vec<Value<'js>>) -> rquickjs::Result<()> {
    let text: Vec<String> = values.iter().map(|value| text_of(ctx, value)).collect();
    let host = ctx
        .userdata::<Host>()
        .ok_or_else(|| Exception::throw_message(ctx, "the script host is gone"))?;
    host.0
        .borrow_mut()
        .logs
        .push(format!("{prefix}{}", text.join(" ")));
    Ok(())
}

/// A value as a console line: strings as they are, anything else as JSON.
fn text_of<'js>(ctx: &Ctx<'js>, value: &Value<'js>) -> String {
    if let Some(text) = value.as_string() {
        return text.to_string().unwrap_or_default();
    }
    match ctx.json_stringify(value.clone()) {
        Ok(Some(text)) => text.to_string().unwrap_or_default(),
        _ => "undefined".to_owned(),
    }
}

/// `apply(commands)`: queues commands into the run's batch, after the groups
/// defined before it.
fn apply<'js>(ctx: Ctx<'js>, commands: Value<'js>) -> rquickjs::Result<()> {
    let not_commands = "apply takes an array of commands, each {kind, args}.";
    let text = ctx
        .json_stringify(commands)?
        .ok_or_else(|| Exception::throw_message(&ctx, not_commands))?
        .to_string()?;
    let Json::Array(items) = serde_json::from_str::<Json>(&text)
        .map_err(|e| Exception::throw_message(&ctx, &e.to_string()))?
    else {
        return Err(Exception::throw_message(&ctx, not_commands));
    };
    let host = ctx
        .userdata::<Host>()
        .ok_or_else(|| Exception::throw_message(&ctx, "the script host is gone"))?;
    host.0.borrow_mut().ops.extend(items);
    Ok(())
}

/// Turns a caught error into the script's failure, with its line when the
/// stack names one in the script.
fn describe(
    caught: CaughtError<'_>,
    script: &Stripped,
    failure_position: Option<(u32, u32)>,
) -> ScriptError {
    let (message, stack) = match caught {
        CaughtError::Exception(exception) => (
            exception
                .message()
                .unwrap_or_else(|| "the script threw".to_owned()),
            exception.stack(),
        ),
        CaughtError::Value(value) => (format!("the script threw {}", value_text(&value)), None),
        CaughtError::Error(error) => (error.to_string(), None),
    };
    if message == "interrupted" {
        return ScriptError {
            message: format!(
                "the script ran longer than {} s and was stopped",
                TIME_LIMIT.as_secs()
            ),
            line: None,
        };
    }
    // A builder rejection names the call it's about; anything else names the
    // innermost script frame on the stack.
    let position = failure_position.or_else(|| stack.as_deref().and_then(script_position));
    let line = position.and_then(|(line, column)| script.source_line(line, column));
    ScriptError { message, line }
}

/// The position in the script that is running now: the innermost frame of the
/// script on the stack, as the generated line and column.
fn current_position(ctx: &Ctx<'_>) -> Option<(u32, u32)> {
    let error = Exception::from_message(ctx.clone(), "").ok()?;
    error.stack().as_deref().and_then(script_position)
}

/// The first `script.ts:LINE:COLUMN` in a stack, as its one-based position.
fn script_position(stack: &str) -> Option<(u32, u32)> {
    let at = stack.find(&format!("{SCRIPT}:"))?;
    let mut parts = stack[at + SCRIPT.len() + 1..].split(':');
    let line = parts.next()?.trim().parse().ok()?;
    let column = parts
        .next()
        .and_then(|c| {
            c.trim()
                .split(|ch: char| !ch.is_ascii_digit())
                .next()?
                .parse()
                .ok()
        })
        .unwrap_or(1);
    Some((line, column))
}

fn value_text(value: &Value<'_>) -> String {
    value
        .as_string()
        .and_then(|text| text.to_string().ok())
        .unwrap_or_else(|| "a value that isn't an error".to_owned())
}

/// The loader's modules: the facade under its name, and the facade's own
/// relative imports. Nothing else resolves.
struct Modules;

impl Resolver for Modules {
    fn resolve<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        if name == FACADE {
            return Ok(FACADE_FILE.to_owned());
        }
        if base != SCRIPT && name.starts_with('.') {
            let dir = base.rsplit_once('/').map_or("", |(dir, _)| dir);
            let path = normalize(&format!("{dir}/{name}.ts"));
            if super::embedded::source(&path).is_some() {
                return Ok(path);
            }
        }
        Err(Exception::throw_message(
            ctx,
            &format!("a script can import only \"{FACADE}\", not \"{name}\""),
        ))
    }
}

impl Loader for Modules {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, Declared>> {
        let source =
            module_source(name).map_err(|message| Exception::throw_message(ctx, &message))?;
        Module::declare(ctx.clone(), name, source)
    }
}

/// An embedded module's JavaScript: its types stripped, and for the backend,
/// the hand-off to the facade.
fn module_source(name: &str) -> Result<String, String> {
    let text = super::embedded::source(name)
        .ok_or_else(|| format!("the module \"{name}\" isn't part of the facade"))?;
    let stripped = strip::strip(name, text)
        .map_err(|error| format!("the facade module {name} doesn't strip: {}", error.message))?;
    let mut code = stripped.code;
    if name == BACKEND_FILE {
        code.push_str(BACKEND_HOOK);
    }
    Ok(code)
}

/// `a/./b/../c` as `a/c`.
fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn thrown<'js>(ctx: &Ctx<'js>, error: CallError) -> rquickjs::Error {
    Exception::throw_message(ctx, &failure_json(failure(vec![error], vec![])))
}

/// Runs a builder call's result: records where the script made the call, so a
/// rejection at `finish` can name the line, then throws any error the call made.
fn call<'js, T>(ctx: &Ctx<'js>, result: Result<T, CallError>) -> rquickjs::Result<T> {
    let position = current_position(ctx);
    if let Some(host) = ctx.userdata::<Host>() {
        host.0.borrow_mut().call_positions.push(position);
    }
    result.map_err(|error| thrown(ctx, error))
}

/// The builder as a script sees it: the methods and arguments of the
/// WebAssembly binding's `GroupBuilderHandle`, each one call on the Rust
/// `Describer`.
#[derive(Trace, JsLifetime)]
#[rquickjs::class]
pub struct GroupBuilderHandle {
    #[qjs(skip_trace)]
    describer: Describer,
}

#[rquickjs::methods(rename_all = "camelCase")]
impl GroupBuilderHandle {
    #[qjs(constructor)]
    pub fn new<'js>(
        ctx: Ctx<'js>,
        id: String,
        label: String,
        category: String,
        meta_json: String,
    ) -> rquickjs::Result<Self> {
        let describer = Describer::new(&id, &label, &category, &meta_json)
            .map_err(|e| Exception::throw_message(&ctx, &e))?;
        Ok(Self { describer })
    }

    pub fn type_variable<'js>(
        &mut self,
        ctx: Ctx<'js>,
        key: String,
        name: String,
        types_json: String,
    ) -> rquickjs::Result<u32> {
        call(&ctx, self.describer.type_variable(&key, &name, &types_json))
    }

    pub fn input<'js>(
        &mut self,
        ctx: Ctx<'js>,
        key: String,
        options_json: String,
    ) -> rquickjs::Result<u32> {
        call(&ctx, self.describer.input(&key, &options_json))
    }

    pub fn enum_input<'js>(
        &mut self,
        ctx: Ctx<'js>,
        key: String,
        options_json: String,
    ) -> rquickjs::Result<u32> {
        call(&ctx, self.describer.enum_input(&key, &options_json))
    }

    pub fn toggle_input<'js>(
        &mut self,
        ctx: Ctx<'js>,
        key: String,
        options_json: String,
    ) -> rquickjs::Result<u32> {
        call(&ctx, self.describer.toggle_input(&key, &options_json))
    }

    pub fn output<'js>(
        &mut self,
        ctx: Ctx<'js>,
        key: String,
        source_json: String,
        options_json: String,
    ) -> rquickjs::Result<()> {
        call(
            &ctx,
            self.describer.output(&key, &source_json, &options_json),
        )
    }

    pub fn op<'js>(
        &mut self,
        ctx: Ctx<'js>,
        node_type: String,
        operands_json: String,
    ) -> rquickjs::Result<u32> {
        call(&ctx, self.describer.op(&node_type, &operands_json))
    }

    pub fn node<'js>(
        &mut self,
        ctx: Ctx<'js>,
        node_type: String,
        spec_json: String,
    ) -> rquickjs::Result<u32> {
        call(&ctx, self.describer.node(&node_type, &spec_json))
    }

    pub fn out<'js>(&mut self, ctx: Ctx<'js>, socket: u32, name: String) -> rquickjs::Result<u32> {
        call(&ctx, self.describer.out(socket, &name))
    }

    pub fn constant<'js>(
        &mut self,
        ctx: Ctx<'js>,
        ty_json: String,
        value_json: String,
    ) -> rquickjs::Result<u32> {
        call(&ctx, self.describer.constant(&ty_json, &value_json))
    }

    pub fn vec<'js>(
        &mut self,
        ctx: Ctx<'js>,
        ty_json: String,
        components_json: String,
    ) -> rquickjs::Result<u32> {
        call(&ctx, self.describer.vec(&ty_json, &components_json))
    }

    pub fn width_switch<'js>(
        &mut self,
        ctx: Ctx<'js>,
        value_json: String,
        cases_json: String,
    ) -> rquickjs::Result<u32> {
        call(&ctx, self.describer.width_switch(&value_json, &cases_json))
    }

    pub fn width_switch_as<'js>(
        &mut self,
        ctx: Ctx<'js>,
        ty_json: String,
        value_json: String,
        cases_json: String,
    ) -> rquickjs::Result<u32> {
        call(
            &ctx,
            self.describer
                .width_switch_as(&ty_json, &value_json, &cases_json),
        )
    }

    #[qjs(rename = "match")]
    pub fn match_on<'js>(
        &mut self,
        ctx: Ctx<'js>,
        selector: u32,
        cases_json: String,
        options_json: String,
    ) -> rquickjs::Result<u32> {
        call(
            &ctx,
            self.describer
                .match_on(selector, &cases_json, &options_json),
        )
    }

    pub fn index_switch<'js>(
        &mut self,
        ctx: Ctx<'js>,
        index_json: String,
        ty_json: String,
        cases_json: String,
    ) -> rquickjs::Result<u32> {
        call(
            &ctx,
            self.describer
                .index_switch(&index_json, &ty_json, &cases_json),
        )
    }

    pub fn wireless<'js>(
        &mut self,
        ctx: Ctx<'js>,
        label: String,
        source_json: String,
    ) -> rquickjs::Result<u32> {
        call(&ctx, self.describer.wireless(&label, &source_json))
    }

    pub fn call<'js>(
        &mut self,
        ctx: Ctx<'js>,
        target_json: String,
        feeds_json: String,
        label: Option<String>,
    ) -> rquickjs::Result<Vec<u32>> {
        call(&ctx, self.describer.call(&target_json, &feeds_json, label))
    }

    pub fn render_texture<'js>(
        &mut self,
        ctx: Ctx<'js>,
        items_json: String,
        options_json: String,
    ) -> rquickjs::Result<Vec<u32>> {
        call(
            &ctx,
            self.describer.render_texture(&items_json, &options_json),
        )
    }

    pub fn open_zone<'js>(
        &mut self,
        ctx: Ctx<'js>,
        kind: String,
        iterations_json: String,
    ) -> rquickjs::Result<u32> {
        call(&ctx, self.describer.open_zone(&kind, &iterations_json))
    }

    pub fn zone_item<'js>(
        &mut self,
        ctx: Ctx<'js>,
        zone: u32,
        item_json: String,
    ) -> rquickjs::Result<u32> {
        call(&ctx, self.describer.zone_item(zone, &item_json))
    }

    pub fn zone_iteration<'js>(&mut self, ctx: Ctx<'js>, zone: u32) -> rquickjs::Result<u32> {
        call(&ctx, self.describer.zone_iteration(zone))
    }

    pub fn zone_state<'js>(
        &mut self,
        ctx: Ctx<'js>,
        zone: u32,
        label: String,
    ) -> rquickjs::Result<u32> {
        call(&ctx, self.describer.zone_state(zone, &label))
    }

    pub fn zone_set<'js>(
        &mut self,
        ctx: Ctx<'js>,
        zone: u32,
        label: String,
        operand_json: String,
    ) -> rquickjs::Result<()> {
        call(&ctx, self.describer.zone_set(zone, &label, &operand_json))
    }

    pub fn close_zone<'js>(&mut self, ctx: Ctx<'js>, zone: u32) -> rquickjs::Result<Vec<u32>> {
        call(&ctx, self.describer.close_zone(zone))
    }

    pub fn begin_frame<'js>(&mut self, ctx: Ctx<'js>, frame_json: String) -> rquickjs::Result<()> {
        call(&ctx, self.describer.begin_frame(&frame_json))
    }

    pub fn end_frame<'js>(&mut self, ctx: Ctx<'js>) -> rquickjs::Result<()> {
        call(&ctx, self.describer.end_frame())
    }

    /// Finishes the group: its definition is queued as an import, and its
    /// warnings are recorded. A group the builder rejects throws its failure.
    pub fn finish<'js>(&mut self, ctx: Ctx<'js>) -> rquickjs::Result<String> {
        let described = match self.describer.finish() {
            Ok(described) => described,
            Err(failure) => {
                if let Some(host) = ctx.userdata::<Host>() {
                    let mut recorded = host.0.borrow_mut();
                    recorded.failure_position = failure.errors.iter().find_map(|error| {
                        let call = error.call.as_ref()?;
                        recorded.call_positions.get(call.index).copied().flatten()
                    });
                }
                return Err(Exception::throw_message(&ctx, &failure_json(failure)));
            }
        };
        let entry = serde_json::to_value(&described.entry)
            .map_err(|e| Exception::throw_message(&ctx, &e.to_string()))?;
        let diagnostics = serde_json::to_value(&described.diagnostics)
            .map_err(|e| Exception::throw_message(&ctx, &e.to_string()))?;
        let id = entry["id"].as_str().unwrap_or_default().to_owned();
        let label = entry["label"].as_str().unwrap_or_default().to_owned();
        let host = ctx
            .userdata::<Host>()
            .ok_or_else(|| Exception::throw_message(&ctx, "the script host is gone"))?;
        {
            let mut recorded = host.0.borrow_mut();
            recorded.ops.push(json!({
                "kind": "importGroups",
                "args": { "files": [{ "groups": [entry.clone()], "assets": [] }] },
            }));
            recorded.groups.push(Group {
                id: id.clone(),
                label,
            });
            for warning in described.diagnostics.iter() {
                recorded
                    .warnings
                    .push(format!("{id}: {}: {}", warning.code, warning.message));
            }
        }
        Ok(json!({ "entry": entry, "diagnostics": diagnostics }).to_string())
    }
}
