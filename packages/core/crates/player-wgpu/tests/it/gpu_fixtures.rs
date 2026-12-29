//! Runs `fixtures/gpu` on the native renderer, with the checks the browser's
//! `/gpu-tests` page makes (`measureGpuFixture` in `packages/runtime`): pixels read
//! back, the CPU evaluator's colours, and flow. Each fixture prints a PASS, FAIL or
//! SKIP line with its reason; run with `--nocapture` to see them. `GPU_TESTS_ONLY=<names>` draws
//! only the fixtures whose name holds one of these parts, comma separated.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Instant;

use player_core::player::{ColourSpace, FrameInputs, Player, Present, PresentTo};
use player_plan::Format;
use player_wgpu::{Error, FrameRequest, PlanInput, Renderer, shaders_from_render};
use serde_json::Value;
use shader_graph::codegen::{ShaderOptions, render_plan_wire_json, to_player_plan};
use shader_graph::evaluate::{Clock, EvalOptions};
use shader_graph::export::plan_options;
use shader_graph::graph::{ColorSpace as GraphColour, GraphModel, GraphProject, ROOT_ID};
use shader_graph::node_tables;

use crate::gpu_passes::{self, Key, Store};

/// The stored passes, and what every key holds of this machine and the sources.
struct Gate {
    store: Store,
    environment: String,
    evaluator: String,
}

impl Gate {
    fn open() -> Self {
        let root = repo_root();
        Gate {
            store: Store::open(gpu_passes::store_dir(&root)),
            environment: gpu_passes::environment(&root, &adapter_text()),
            evaluator: gpu_passes::evaluator_digest(&root)
                .expect("shader-graph's sources can be read"),
        }
    }

    fn key(&self, kind: &str, name: &str, parts: &[(&str, &[u8])], cpu: bool) -> String {
        let mut key = Key::default();
        key.part("environment", self.environment.as_bytes())
            .part("kind", kind.as_bytes())
            .part("name", name.as_bytes());
        for (part, bytes) in parts {
            key.part(part, bytes);
        }
        if cpu {
            key.part("evaluator", self.evaluator.as_bytes());
        }
        key.finish()
    }
}

/// The threads that share a suite's projects, each drawing with a renderer of its own. Four
/// ran out of GPU memory on the 8 GB test card: one fixture alone peaks at 4.2 GB.
const WORKERS: usize = 3;

/// Runs `work` on every item over `WORKERS` threads, each with a renderer of its own, and
/// returns the results in the items' order. A failed renderer fails the whole run.
fn spread<T: Sync, R: Send>(
    items: &[T],
    work: impl Fn(&mut Renderer, &T) -> R + Sync,
) -> Result<Vec<R>, Error> {
    let next = AtomicUsize::new(0);
    let workers = WORKERS.min(items.len()).max(1);
    let (next, work) = (&next, &work);
    let runs: Vec<Result<Vec<(usize, R)>, Error>> = thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(move || {
                    let mut renderer = Renderer::headless()?;
                    let mut out = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(i) else { break };
                        out.push((i, work(&mut renderer, item)));
                    }
                    Ok(out)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    });
    let mut slots: Vec<Option<R>> = items.iter().map(|_| None).collect();
    for run in runs {
        for (i, result) in run? {
            slots[i] = Some(result);
        }
    }
    Ok(slots
        .into_iter()
        .map(|slot| slot.expect("every item was run"))
        .collect())
}

#[derive(Clone)]
struct Frame {
    time: f64,
    delta: f64,
    frame: f64,
    /// The live values the host gives this frame, by name; the rest are their defaults.
    live: Vec<(String, f64)>,
    /// The points the host's tracking gives this frame: a tracker (its place in the plan's list), a
    /// person, a set, and its points' numbers one after another.
    tracking: Vec<(u32, u32, u32, Vec<f32>)>,
}

/// The frame drawn when an expectation gives none.
const DEFAULT_FRAME: Frame = Frame {
    time: 0.0,
    delta: 1.0 / 60.0,
    frame: 0.0,
    live: Vec::new(),
    tracking: Vec::new(),
};

enum Outcome {
    Passed(String),
    Skipped(String),
    /// A pass an earlier run recorded under the same key; nothing was drawn.
    Reused,
}

/// The adapter as `Debug` text, from the request `Renderer::headless` makes.
fn adapter_text() -> String {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
        apply_limit_buckets: false,
    }));
    match adapter {
        Ok(adapter) => format!("{:?}", adapter.get_info()),
        Err(error) => format!("no adapter: {error}"),
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

/// An image asset's bytes. Each picture is stored once, under its hash, in
/// `fixtures/assets/images`; the project's `file` is a bundle path, with no file behind it.
pub(crate) fn image_bytes(asset: &Value) -> Result<Vec<u8>, String> {
    let id = asset["id"].as_str().ok_or("an asset has no id")?;
    let hash = asset["hash"]
        .as_str()
        .ok_or_else(|| format!("asset {id} has no hash"))?;
    let path = repo_root()
        .join("fixtures/assets/images")
        .join(format!("{hash}.png"));
    fs::read(&path).map_err(|e| format!("asset {id}: {e}"))
}

/// Whether `GPU_TESTS_ONLY`, if it's set, asks for the project `name`.
fn asked_for(name: &str) -> bool {
    std::env::var("GPU_TESTS_ONLY").map_or(true, |only| {
        only.split(',').any(|part| name.contains(part.trim()))
    })
}

fn fixture_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(repo_root().join("fixtures/gpu"))
        .expect("the GPU fixtures are there")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.join("project.json").is_file())
        .filter(|p| asked_for(&p.file_name().unwrap_or_default().to_string_lossy()))
        .collect();
    assert!(
        !dirs.is_empty(),
        "no fixture is named as GPU_TESTS_ONLY asks"
    );
    dirs.sort();
    dirs
}

#[test]
fn gpu_fixtures() {
    run_suite(&editor_options(), "");
}

/// Writes what `tools/check-test-times.ts` prints after the run when the run's end only waited
/// for a few fixtures: more than 5 s and 5% of the run, with `WORKERS` threads. Nextest keeps
/// no output of a passing test, so it goes to a file; no warning removes the file.
fn report_waiting(suffix: &str, spans: &[(String, f64, f64)]) {
    let file = repo_root()
        .join(".nx/test-times")
        .join(format!("gpu-fixtures{}.txt", suffix.replace(' ', "-")));
    let _ = fs::remove_file(&file);
    let end = spans.iter().map(|span| span.2).fold(0.0, f64::max);
    let last_start = spans.iter().map(|span| span.1).fold(0.0, f64::max);
    let waiting = end - last_start;
    if waiting <= 5.0 || waiting <= 0.05 * end {
        return;
    }
    let mut running: Vec<_> = spans
        .iter()
        .filter(|span| span.1 <= last_start && span.2 > last_start)
        .collect();
    running.sort_by(|a, b| b.2.total_cmp(&a.2));
    let names: Vec<String> = running
        .iter()
        .map(|(name, started, ended)| {
            format!(
                "{name} ({:.1} s, started at {started:.1} s)",
                ended - started
            )
        })
        .collect();
    let text = format!(
        "the GPU fixtures{suffix}: the last {waiting:.1} s of the {end:.1} s run only waited for {} \
         fixture{}: {}. They start longest first from the times of the last run, so this is a first \
         run, a fixture that got slower, or one too long to split across threads.\n",
        running.len(),
        if running.len() == 1 { "" } else { "s" },
        names.join(", "),
    );
    let _ = fs::create_dir_all(file.parent().unwrap_or(Path::new(".")));
    let _ = fs::write(file, text);
}

/// The fixtures planned as an export plans them (`plan_options`), which the browser's
/// exported element draws: the root's props are uniforms, and nothing else is.
#[test]
fn gpu_fixtures_as_exported() {
    run_suite(&plan_options(true), " as exported");
}

/// Draws every fixture with `options`, checking each one's expectations. `suffix` marks the
/// suite's name, and its passes' keys, apart from the editor's.
fn run_suite(options: &ShaderOptions, suffix: &str) {
    if let Err(error) = Renderer::headless() {
        println!("SKIP every GPU fixture: {error}");
        return;
    }
    let (mut passed, mut failed, mut skipped, mut reused) = (0, 0, 0, 0);
    let mut failures = Vec::new();
    let mut dirs = fixture_dirs();
    let gate = Gate::open();
    let times = gpu_passes::times_dir(&repo_root());
    let name_of = |dir: &Path| {
        dir.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
            + suffix
    };
    // The longest first: the run ends when the last fixture does, and a long one started last
    // leaves the other threads idle. A fixture with no time yet starts before them all.
    gpu_passes::longest_first(&mut dirs, |dir| {
        gpu_passes::drawing_seconds(&times, &name_of(dir))
    });
    let run_start = Instant::now();
    let timed = spread(&dirs, |renderer, dir| {
        let started = run_start.elapsed().as_secs_f64();
        let outcome = run_fixture(renderer, dir, &gate, options, suffix);
        (outcome, started, run_start.elapsed().as_secs_f64())
    })
    .expect("a renderer starts, as it did for the check");
    let mut spans = Vec::new();
    let mut outcomes = Vec::new();
    for (dir, (outcome, started, ended)) in dirs.iter().zip(timed) {
        if matches!(outcome, Ok(Outcome::Passed(_))) {
            gpu_passes::record_drawing_seconds(&times, &name_of(dir), ended - started);
            spans.push((name_of(dir), started, ended));
        }
        outcomes.push(outcome);
    }
    report_waiting(suffix, &spans);
    for (dir, outcome) in dirs.iter().zip(outcomes) {
        let name = dir
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
            + suffix;
        match outcome {
            Ok(Outcome::Passed(summary)) => {
                passed += 1;
                println!("PASS {name}: {summary}");
            }
            Ok(Outcome::Reused) => {
                reused += 1;
                println!("REUSED {name}");
            }
            Ok(Outcome::Skipped(reason)) => {
                skipped += 1;
                println!("SKIP {name}: {reason}");
            }
            Err(message) => {
                failed += 1;
                println!("FAIL {name}: {message}");
                failures.push(name);
            }
        }
    }
    println!(
        "gpu fixtures: {passed} passed, {reused} reused, {failed} failed, {skipped} skipped, of {}",
        dirs.len()
    );
    assert!(
        failed == 0,
        "{failed} GPU fixtures failed: {}",
        failures.join(", ")
    );
}

fn run_fixture(
    renderer: &mut Renderer,
    dir: &Path,
    gate: &Gate,
    options: &ShaderOptions,
    suffix: &str,
) -> Result<Outcome, String> {
    let project_text = read_text(&dir.join("project.json"))?;
    let project_json: Value = serde_json::from_str(&project_text).map_err(|e| e.to_string())?;
    let expect: Value = serde_json::from_str(&read_text(&dir.join("expect.json"))?)
        .map_err(|e| format!("expect.json: {e}"))?;

    // The audio's block values are analysed in the browser; the native renderer doesn't take them yet.
    if project_json["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|asset| asset["kind"].as_str() == Some("audio"))
    {
        return Ok(Outcome::Skipped(
            "its audio is analysed in the browser, which supplies the block values".to_owned(),
        ));
    }
    let mut media = HashMap::new();
    let mut videos = HashSet::new();
    for asset in project_json["assets"].as_array().into_iter().flatten() {
        let id = asset["id"].as_str().ok_or("an asset has no id")?;
        if asset["kind"].as_str() == Some("video") {
            videos.insert(id.to_owned());
            continue;
        }
        let bytes = image_bytes(asset)?;
        media.insert(id.to_owned(), bytes);
    }
    // The picture every camera of the project gives, from the asset the expectation names.
    if let Some(camera) = expect["camera"].as_str() {
        let picture = media
            .get(camera)
            .cloned()
            .ok_or_else(|| format!("camera: no asset {camera}"))?;
        media.insert(frame_ir::live::CAMERA_PREFIX.to_owned(), picture);
    }
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let case = Case {
        name: &format!("fixture {name}{suffix}"),
        project_text: &project_text,
        media: &media,
        videos: &videos,
        expect: &expect,
        folder: Some(dir),
    };
    draw_and_check(renderer, &case, options, gate)
}

/// The codegen options of the editor's preview: the root's unlinked inputs are read from uniforms.
fn editor_options() -> ShaderOptions {
    ShaderOptions {
        uniform_scopes: vec![ROOT_ID.to_owned()],
        ..ShaderOptions::default()
    }
}

struct Case<'a> {
    name: &'a str,
    project_text: &'a str,
    media: &'a HashMap<String, Vec<u8>>,
    videos: &'a HashSet<String>,
    expect: &'a Value,
    /// Where the pictures the checks compare with are.
    folder: Option<&'a Path>,
}

/// Draws the project as `expect` describes it (its format, canvas, colour space,
/// frames and checks, in the GPU fixture shape the browser reads) and checks the
/// drawn pixels, generating the shader with `options`.
fn draw_and_check(
    renderer: &mut Renderer,
    case: &Case,
    options: &ShaderOptions,
    gate: &Gate,
) -> Result<Outcome, String> {
    let &Case {
        name,
        project_text,
        media,
        videos,
        expect,
        folder,
    } = case;
    let project = GraphProject::from_json(project_text).map_err(|e| format!("project: {e}"))?;
    let model = GraphModel::new(project);
    let program = model.generate_with(options);
    let graph_plan = program.map_err(|e| format!("codegen: {e}"))?.plan;
    let wire = render_plan_wire_json(&graph_plan);
    let shaders = shaders_from_render(&wire).map_err(|e| e.to_string())?;
    let (plan, program) = to_player_plan(&graph_plan).map_err(|e| e.to_string())?;
    let plan_json = serde_json::to_vec(&plan).map_err(|e| e.to_string())?;
    let program_json = serde_json::to_vec(&program).map_err(|e| e.to_string())?;
    let shaders_json = wire.to_string();
    let expect_json = serde_json::to_vec(expect).map_err(|e| e.to_string())?;
    let files = folder.map_or(Ok(String::new()), gpu_passes::folder_digest);
    let files = files.map_err(|e| format!("the fixture's files: {e}"))?;
    // The pictures are outside the folder, so their bytes are part of the key themselves.
    let media_key = gpu_passes::media_digest(media);
    let cpu = expect["checks"]
        .as_array()
        .is_some_and(|checks| checks.iter().any(|c| c["kind"] == "cpu"));
    // Two draws of a racing fixture needn't agree, so its pass is never stored or reused.
    let racing = expect["racing"].as_bool().unwrap_or(false);
    let key = gate.key(
        "draw",
        name,
        &[
            ("project", project_text.as_bytes()),
            ("expect", expect_json.as_slice()),
            ("files", files.as_bytes()),
            ("media", media_key.as_bytes()),
            ("plan", plan_json.as_slice()),
            ("frame-program", program_json.as_slice()),
            ("shaders", shaders_json.as_bytes()),
        ],
        cpu,
    );
    if !racing && gate.store.reuse(&key) {
        return Ok(Outcome::Reused);
    }
    let mut player = Player::load(plan, program)
        .map_err(|code| format!("the player can't load the plan (code {code})"))?;
    let format = match expect["format"].as_str().unwrap_or("rgba32float") {
        "rgba16float" => Format::Rgba16Float,
        _ => Format::Rgba32Float,
    };
    player.set_target_format(format);

    let size = (
        expect["size"]["width"].as_u64().ok_or("size.width")? as u32,
        expect["size"]["height"].as_u64().ok_or("size.height")? as u32,
    );
    let colour = colour_space(expect["colorSpace"].as_str().unwrap_or("srgb"));
    let frames = match expect["frames"].as_array() {
        Some(list) => list.iter().map(frame_of).collect::<Result<Vec<_>, _>>()?,
        None => vec![DEFAULT_FRAME],
    };
    let checks = expect["checks"].as_array().ok_or("checks")?;
    let read: Vec<usize> = checks
        .iter()
        .map(|check| {
            let i = check["frame"]
                .as_u64()
                .map_or(frames.len().saturating_sub(1), |i| i as usize);
            if i >= frames.len() {
                return Err(format!("a check reads frame {i} of {}", frames.len()));
            }
            Ok(i)
        })
        .collect::<Result<_, _>>()?;

    // A second player of the same plan, which leaves nothing out and must give the same pixels.
    let mut compile = |player| {
        renderer
            .compile(PlanInput {
                player,
                shaders: shaders.clone(),
                media: media.clone(),
                videos: videos.clone(),
            })
            .map_err(|e| e.to_string())
    };
    let mut full = compile(player.fork())?;
    full.set_draw_all(true);
    full.set_alias(false);
    let mut compiled = compile(player)?;
    let mut drawn: HashMap<usize, Vec<f32>> = HashMap::new();
    for (i, frame) in frames.iter().enumerate() {
        // Each frame twice: the repeat is where the most is left out.
        for again in ["", " again"] {
            let mut pixels = Vec::new();
            for plan in [&mut compiled, &mut full] {
                plan.set_live(&frame.live);
                for (tracker, person, set, values) in &frame.tracking {
                    plan.set_tracking(*tracker, *person, *set, values);
                }
                let drawing = renderer.draw(
                    plan,
                    FrameRequest {
                        inputs: FrameInputs {
                            time: frame.time,
                            delta: frame.delta,
                            frame: frame.frame,
                        },
                        canvas: size,
                        colour,
                        present: None,
                        exact_media: true,
                        surface: None,
                    },
                );
                match drawing {
                    Ok(()) => {}
                    Err(Error::VideoUnsupported(asset)) => {
                        return Ok(Outcome::Skipped(format!(
                            "video asset {asset}: the native renderer doesn't decode video yet"
                        )));
                    }
                    Err(error) => return Err(error.to_string()),
                }
                let id = plan.target().ok_or("the frame drew no target")?;
                let texture = plan
                    .texture(id)
                    .ok_or_else(|| format!("the target texture {id} isn't made"))?;
                pixels.push(renderer.read_floats(texture).map_err(|e| e.to_string())?);
            }
            let bits = |values: &[f32]| values.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
            if !racing && bits(&pixels[0]) != bits(&pixels[1]) {
                return Err(format!("frame {i}{again} differs when passes are left out"));
            }
            if again.is_empty() && read.contains(&i) {
                drawn.insert(i, pixels.swap_remove(0));
            }
        }
    }

    let model = GraphModel::new(GraphProject::from_json(project_text).map_err(|e| e.to_string())?);
    let mut summaries = Vec::new();
    for (check, &i) in checks.iter().zip(&read) {
        let pixels = Pixels {
            width: size.0 as usize,
            height: size.1 as usize,
            data: &drawn[&i],
        };
        let summary = match check["kind"].as_str() {
            Some("pixels") => check_pixels(check, &pixels)?,
            Some("cpu") => check_cpu(&model, check, size, colour, frames[i].clone(), &pixels)?,
            Some("flow") => check_flow(check, &pixels)?,
            Some("image") => check_image(check, &pixels)?,
            Some("zero") => check_zero(check, &pixels)?,
            other => return Err(format!("unknown check {other:?}")),
        };
        summaries.push(summary);
    }
    if !racing {
        gate.store
            .record(&key)
            .map_err(|e| format!("the pass store: {e}"))?;
    }
    Ok(Outcome::Passed(format!(
        "{} check{}: {}",
        checks.len(),
        if checks.len() == 1 { "" } else { "s" },
        summaries.join(", ")
    )))
}

fn read_text(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn colour_space(name: &str) -> ColourSpace {
    if name == "display-p3" {
        ColourSpace::DisplayP3
    } else {
        ColourSpace::Srgb
    }
}

fn frame_of(value: &Value) -> Result<Frame, String> {
    Ok(Frame {
        time: value["time"].as_f64().ok_or("frame.time")?,
        delta: value["delta"].as_f64().ok_or("frame.delta")?,
        frame: value["frame"].as_f64().ok_or("frame.frame")?,
        live: match value["live"].as_object() {
            Some(values) => values
                .iter()
                .map(|(name, v)| Ok((name.clone(), v.as_f64().ok_or("frame.live")?)))
                .collect::<Result<_, String>>()?,
            None => Vec::new(),
        },
        tracking: match value["tracking"].as_array() {
            Some(sets) => sets
                .iter()
                .map(tracked_set)
                .collect::<Result<_, String>>()?,
            None => Vec::new(),
        },
    })
}

/// `{ "tracker": 0, "person": 0, "set": "body", "points": [[x, y, depth, confidence, seen, metres x, y, z], ...] }`.
fn tracked_set(value: &Value) -> Result<(u32, u32, u32, Vec<f32>), String> {
    let number = |key: &str| {
        value[key]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or(format!("frame.tracking.{key}"))
    };
    let set = value["set"]
        .as_str()
        .and_then(frame_ir::tracking::Set::from_key)
        .ok_or("frame.tracking.set")?;
    let points = value["points"].as_array().ok_or("frame.tracking.points")?;
    let mut values = Vec::new();
    for point in points {
        let numbers = point.as_array().ok_or("frame.tracking.points")?;
        for at in 0..set.stride() {
            let given = numbers.get(at).and_then(Value::as_f64).unwrap_or(0.0);
            values.push(given as f32);
        }
    }
    Ok((
        number("tracker")?,
        number("person")?,
        set.index() as u32,
        values,
    ))
}

/// A number JSON may hold as a string: `"NaN"`, `"Infinity"`, `"-Infinity"` or `"-0"`.
fn exact(value: &Value) -> Result<f64, String> {
    if let Some(n) = value.as_f64() {
        return Ok(n);
    }
    match value.as_str() {
        Some("NaN") => Ok(f64::NAN),
        Some("Infinity") => Ok(f64::INFINITY),
        Some("-Infinity") => Ok(f64::NEG_INFINITY),
        Some("-0") => Ok(-0.0),
        _ => Err(format!("{value} isn't a number")),
    }
}

/// The error of `actual` against `expected`, and whether it's off, as `format.ts` defines an off value.
fn compare(actual: f64, expected: f64, abs: f64, rel: f64) -> (f64, bool) {
    if expected.is_nan() {
        return if actual.is_nan() {
            (0.0, false)
        } else {
            (f64::INFINITY, true)
        };
    }
    if actual.is_nan() {
        return (f64::INFINITY, true);
    }
    // A negative zero is a behaviour of its own: it's pinned, so +0 is off.
    if expected == 0.0 && expected.is_sign_negative() {
        return (0.0, !(actual == 0.0 && actual.is_sign_negative()));
    }
    if actual == expected {
        return (0.0, false);
    }
    if !actual.is_finite() || !expected.is_finite() {
        return (f64::INFINITY, true);
    }
    let diff = (actual - expected).abs();
    (diff, diff > abs && diff > rel * expected.abs())
}

fn tolerance(check: &Value) -> Result<(f64, f64), String> {
    let tol = &check["tolerance"];
    Ok((
        tol["abs"].as_f64().ok_or("tolerance.abs")?,
        tol["rel"].as_f64().unwrap_or(0.0),
    ))
}

struct Pixels<'a> {
    width: usize,
    height: usize,
    data: &'a [f32],
}

impl Pixels<'_> {
    fn at(&self, x: usize, y: usize) -> [f64; 4] {
        let i = (y * self.width + x) * 4;
        std::array::from_fn(|k| f64::from(self.data.get(i + k).copied().unwrap_or(f32::NAN)))
    }
}

type CheckResult = Result<String, String>;

fn check_pixels(check: &Value, pixels: &Pixels) -> CheckResult {
    let (abs, rel) = tolerance(check)?;
    let mut misses = Vec::new();
    let mut worst = 0f64;
    for pixel in check["pixels"].as_array().ok_or("pixels")? {
        let x = pixel["x"].as_u64().ok_or("pixel.x")? as usize;
        let y = pixel["y"].as_u64().ok_or("pixel.y")? as usize;
        let got = pixels.at(x, y);
        for (channel, want) in pixel["rgba"].as_array().ok_or("rgba")?.iter().enumerate() {
            if want.is_null() {
                continue;
            }
            let expected = exact(want)?;
            let (error, off) = compare(got[channel], expected, abs, rel);
            worst = worst.max(error);
            if off {
                misses.push(format!(
                    "({x}, {y}) {}: {}, expected {expected}",
                    ['r', 'g', 'b', 'a'][channel],
                    got[channel]
                ));
            }
        }
    }
    if !misses.is_empty() {
        return Err(format!(
            "pixels: {} off, {}",
            misses.len(),
            misses
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    Ok(format!("pixels max error {}", shown(worst)))
}

fn check_cpu(
    model: &GraphModel,
    check: &Value,
    size: (u32, u32),
    colour: ColourSpace,
    frame: Frame,
    pixels: &Pixels,
) -> CheckResult {
    let (abs, rel) = tolerance(check)?;
    let (width, height) = (size.0 as usize, size.1 as usize);
    let region = &check["region"];
    let (rx, ry, rw, rh) = if region.is_null() {
        (0, 0, width, height)
    } else {
        (
            region["x"].as_u64().ok_or("region.x")? as usize,
            region["y"].as_u64().ok_or("region.y")? as usize,
            region["width"].as_u64().ok_or("region.width")? as usize,
            region["height"].as_u64().ok_or("region.height")? as usize,
        )
    };
    let stride = check["stride"].as_u64().unwrap_or(1).max(1) as usize;
    let channels: Vec<usize> = match check["channels"].as_array() {
        Some(list) => list
            .iter()
            .map(|c| c.as_u64().map(|c| c as usize).ok_or("channel"))
            .collect::<Result<_, _>>()?,
        None => vec![0, 1, 2, 3],
    };
    let max_off = check["maxOff"].as_f64().unwrap_or(0.0);
    let sample: Vec<(usize, usize)> = (0..rh)
        .step_by(stride)
        .flat_map(|dy| (0..rw).step_by(stride).map(move |dx| (rx + dx, ry + dy)))
        .collect();
    let uvs: Vec<[f64; 2]> = sample
        .iter()
        .map(|&(x, y)| {
            [
                (x as f64 + 0.5) / width as f64,
                1.0 - (y as f64 + 0.5) / height as f64,
            ]
        })
        .collect();

    let edge = model
        .root()
        .edges_into("out")
        .find(|e| e.target_handle == "color")
        .ok_or("the output has no link into its color")?;
    let options = EvalOptions {
        color_space: colour_of(colour),
        resolution: [width as f64, height as f64],
        clock: Clock {
            time: frame.time,
            delta: frame.delta,
            frame: frame.frame,
        },
    };
    let reference = model
        .cpu_evaluate_pixels(&edge.source, &edge.source_handle, &options, &uvs)
        .map_err(|e| e.to_string())?;

    let mut worst = 0f64;
    let mut compared = 0usize;
    let mut off = 0usize;
    let mut misses = Vec::new();
    for (p, &(x, y)) in sample.iter().enumerate() {
        let expected = &reference[p * 4..p * 4 + 4];
        let got = pixels.at(x, y);
        for &channel in &channels {
            compared += 1;
            let (error, is_off) = compare(got[channel], expected[channel], abs, rel);
            worst = worst.max(error);
            if is_off {
                off += 1;
                if misses.len() < 5 {
                    misses.push(format!(
                        "({x}, {y}) channel {channel}: {}, cpu {}",
                        got[channel], expected[channel]
                    ));
                }
            }
        }
    }
    if compared == 0 {
        return Err("cpu check compared no pixels".into());
    }
    if off as f64 / compared as f64 > max_off {
        return Err(format!(
            "cpu: {off} of {compared} values off, {}",
            misses.join("; ")
        ));
    }
    Ok(format!("cpu max error {} ({off} off)", shown(worst)))
}

fn colour_of(colour: ColourSpace) -> GraphColour {
    match colour {
        ColourSpace::Srgb => GraphColour::Srgb,
        ColourSpace::DisplayP3 => GraphColour::DisplayP3,
    }
}

/// An image check's picture, `fixtures/assets/pictures/<hash>.rgba32f`, compared with the drawn pixels.
fn check_image(check: &Value, pixels: &Pixels) -> CheckResult {
    let hash = check["hash"].as_str().ok_or("hash")?;
    let path = repo_root()
        .join("fixtures/assets/pictures")
        .join(format!("{hash}.rgba32f"));
    let expected: Vec<f64> = fs::read(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&b| f64::from(f32::from_le_bytes(b)))
        .collect();
    compare_picture(check, &format!("picture {hash}"), expected, pixels)
}

/// A zero check: the region's pixels all zero, so there's no picture to read.
fn check_zero(check: &Value, pixels: &Pixels) -> CheckResult {
    let (_, _, width, height) = region_of(check, pixels)?;
    let expected = vec![0.0; width * height * 4];
    compare_picture(check, "zero", expected, pixels)
}

/// The region a picture check compares, the whole canvas when it has none: x, y, width, height.
fn region_of(check: &Value, pixels: &Pixels) -> Result<(usize, usize, usize, usize), String> {
    let region = &check["region"];
    if region.is_null() {
        return Ok((0, 0, pixels.width, pixels.height));
    }
    let side = |key: &str| {
        region[key]
            .as_u64()
            .map(|v| v as usize)
            .ok_or_else(|| format!("region.{key}"))
    };
    Ok((side("x")?, side("y")?, side("width")?, side("height")?))
}

fn compare_picture(check: &Value, name: &str, expected: Vec<f64>, pixels: &Pixels) -> CheckResult {
    let relative = check["relativeError"].as_f64().unwrap_or(0.0);
    let max_error = check["maxError"].as_f64().unwrap_or(0.0);
    let (rx, ry, rw, rh) = region_of(check, pixels)?;
    if expected.len() != rw * rh * 4 {
        return Err(format!(
            "{name} doesn't hold the region's {} pixels",
            rw * rh
        ));
    }
    let (mut sum, mut compared, mut worst) = (0f64, 0usize, 0f64);
    for (i, want) in expected.as_chunks::<4>().0.iter().enumerate() {
        let got = pixels.at(rx + i % rw, ry + i / rw);
        let error = want
            .iter()
            .zip(got)
            .filter(|(want, _)| !want.is_nan())
            .map(|(want, got)| {
                if got.is_nan() {
                    f64::INFINITY
                } else {
                    (got - want).abs() - (relative * want.abs() - max_error).max(0.0)
                }
            })
            .reduce(f64::max);
        if let Some(error) = error {
            compared += 1;
            sum += error;
            worst = worst.max(error);
        }
    }
    if compared == 0 {
        return Err("image check compared no pixels".into());
    }
    let mean = sum / compared as f64;
    if let Some(max) = check["maxMean"].as_f64()
        && (mean.is_nan() || mean > max)
    {
        return Err(format!("image: mean error {}, over {max}", shown(mean)));
    }
    if let Some(max) = check["maxError"].as_f64()
        && worst > max
    {
        return Err(format!("image: error {}, over {max}", shown(worst)));
    }
    Ok(format!(
        "image mean error {}, max {}",
        shown(mean),
        shown(worst)
    ))
}

/// The motion of the pixel at (x, y), as `(dx, dy)` in pixels, y down.
fn motion_at(
    motion: &Value,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<(f64, f64), String> {
    let cx = x - width / 2.0;
    let cy = y - height / 2.0;
    let number = |key: &str| motion[key].as_f64().ok_or_else(|| format!("motion.{key}"));
    let pair = |key: &str| -> Result<(f64, f64), String> {
        let list = motion[key]
            .as_array()
            .ok_or_else(|| format!("motion.{key}"))?;
        let at = |i: usize| {
            list.get(i)
                .and_then(Value::as_f64)
                .ok_or_else(|| format!("motion.{key}"))
        };
        Ok((at(0)?, at(1)?))
    };
    Ok(match motion["kind"].as_str() {
        Some("translate") => (number("dx")?, number("dy")?),
        Some("zoom") => (cx * number("rate")?, cy * number("rate")?),
        Some("rotate") => (-cy * number("rate")?, cx * number("rate")?),
        Some("disc") => {
            if cx.hypot(cy) < number("radius")? {
                pair("inside")?
            } else {
                pair("outside")?
            }
        }
        other => return Err(format!("unknown motion {other:?}")),
    })
}

fn check_flow(check: &Value, pixels: &Pixels) -> CheckResult {
    let margin = check["margin"].as_u64().ok_or("margin")? as usize;
    let (width, height) = (pixels.width, pixels.height);
    let mut errors = Vec::new();
    for y in margin..height.saturating_sub(margin) {
        for x in margin..width.saturating_sub(margin) {
            let [u, v, ..] = pixels.at(x, y);
            let (dx, dy) = motion_at(
                &check["motion"],
                x as f64 + 0.5,
                y as f64 + 0.5,
                width as f64,
                height as f64,
            )?;
            let error = (u * width as f64 - dx).hypot(-v * height as f64 - dy);
            errors.push(if error.is_finite() {
                error
            } else {
                f64::INFINITY
            });
        }
    }
    if errors.is_empty() {
        return Err("flow check has no pixels clear of the margin".into());
    }
    let mean = errors.iter().sum::<f64>() / errors.len() as f64;
    let bad = errors.iter().filter(|e| **e > 1.0).count() as f64 / errors.len() as f64;
    let max_mean = check["maxMean"].as_f64().ok_or("maxMean")?;
    let max_off = check["maxOff"].as_f64().ok_or("maxOff")?;
    if mean.is_nan() || mean > max_mean {
        return Err(format!(
            "flow: mean error {} px, over {max_mean}",
            shown(mean)
        ));
    }
    if bad > max_off {
        return Err(format!(
            "flow: {} of pixels off by over a pixel, over {max_off}",
            shown(bad)
        ));
    }
    Ok(format!(
        "flow mean error {} px ({} off)",
        shown(mean),
        shown(bad)
    ))
}

fn shown(x: f64) -> String {
    if x == 0.0 {
        "0".into()
    } else {
        format!("{x:.2e}")
    }
}

/// Every node table's fixtures (`shader_graph::node_tables`, the same expansion the
/// browser's `/gpu-tests` page runs), drawn natively three ways: with the root's
/// inputs as uniforms, as the editor's preview draws them; as literals, unfolded;
/// and folded, every node computed in the shader with its literal inputs folded
/// while generating. A case whose table exempts the `webgpu` backend is reported
/// as EXEMPT when it differs, not as a failure.
#[test]
fn node_table_fixtures() {
    if let Err(error) = Renderer::headless() {
        println!("SKIP every node table fixture: {error}");
        return;
    }
    let mut files: Vec<PathBuf> = fs::read_dir(repo_root().join("fixtures/nodes"))
        .expect("the node tables are there")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();

    let mut failures = Vec::new();
    let mut skipped_tables = 0;
    for file in &files {
        let text = read_text(file).expect("a table reads");
        let table = node_tables::parse(&text).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        if table.skip.is_some() {
            skipped_tables += 1;
        }
    }
    let modes = [
        ("uniforms", editor_options()),
        (
            "literals",
            ShaderOptions {
                no_folding: true,
                ..ShaderOptions::default()
            },
        ),
        (
            "folded",
            ShaderOptions {
                no_hoisting: true,
                ..ShaderOptions::default()
            },
        ),
    ];
    let gate = Gate::open();
    let mode_failures: Vec<Vec<String>> = thread::scope(|scope| {
        let runs: Vec<_> = modes
            .iter()
            .map(|(mode, options)| scope.spawn(|| run_mode(mode, options, &files, &gate)))
            .collect();
        runs.into_iter()
            .map(|run| run.join().expect("a node table mode runs"))
            .collect()
    });
    failures.extend(mode_failures.into_iter().flatten());
    println!("{skipped_tables} node tables skipped");
    assert!(
        failures.is_empty(),
        "{} node table fixtures failed: {}",
        failures.len(),
        failures.join(", ")
    );
}

/// One shader-options mode of `node_table_fixtures`: every fixture, on a renderer of its own.
/// Returns the names of the fixtures that failed.
fn run_mode(mode: &str, options: &ShaderOptions, files: &[PathBuf], gate: &Gate) -> Vec<String> {
    let mut renderer = Renderer::headless().expect("the renderer starts, as it did for the check");
    let mut failures = Vec::new();
    let (mut pixel_passed, mut pixel_failed) = (0, 0);
    let (mut sweep_passed, mut sweep_failed) = (0, 0);
    let (mut exempt, mut skipped, mut reused) = (0, 0, 0);
    for file in files {
        let text = read_text(file).expect("a table reads");
        let table = node_tables::parse(&text).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        if table.skip.is_some() {
            continue;
        }
        let fixtures =
            node_tables::expand(&table).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        for fixture in &fixtures {
            let is_case = fixture.expect.is_some();
            let name = format!("{} [{mode}]", fixture.name);
            let project_text =
                serde_json::to_string(&fixture.project).expect("a project serialises");
            let case = Case {
                name: &format!("node {}", fixture.name),
                project_text: &project_text,
                media: &HashMap::new(),
                videos: &HashSet::new(),
                expect: &serde_json::to_value(&fixture.gpu).expect("a fixture serialises"),
                folder: None,
            };
            let outcome = draw_and_check(&mut renderer, &case, options, gate);
            match outcome {
                Ok(Outcome::Reused) => {
                    reused += 1;
                    println!("REUSED {name}");
                }
                Ok(Outcome::Passed(summary)) => {
                    if is_case {
                        pixel_passed += 1;
                    } else {
                        sweep_passed += 1;
                    }
                    println!("PASS {name}: {summary}");
                }
                Ok(Outcome::Skipped(reason)) => {
                    skipped += 1;
                    println!("SKIP {name}: {reason}");
                }
                Err(message) => match &fixture.backends.webgpu {
                    Some(reason) => {
                        exempt += 1;
                        println!("EXEMPT {name}: {message} (table: {reason})");
                    }
                    None => {
                        if is_case {
                            pixel_failed += 1;
                        } else {
                            sweep_failed += 1;
                        }
                        println!("FAIL {name}: {message}");
                        failures.push(name);
                    }
                },
            }
        }
    }
    println!(
        "node table fixtures [{mode}]: cases {pixel_passed} passed, {pixel_failed} failed; \
             sweeps {sweep_passed} passed, {sweep_failed} failed; {reused} reused; {exempt} exempt; {skipped} skipped"
    );
    failures
}

/// Every fixture and perf project through repeated frames, edits, a new canvas and colour space,
/// presentation and seeks, drawn by a player that leaves unchanged passes out and by one that
/// draws them all: the target and what's presented must agree bit for bit.
#[test]
fn leaving_passes_out_keeps_the_pixels() {
    if let Err(error) = Renderer::headless() {
        println!("SKIP: {error}");
        return;
    }
    let mut projects: Vec<(String, PathBuf, (u32, u32))> = fixture_dirs()
        .into_iter()
        .filter_map(|dir| {
            let expect: Value = read_text(&dir.join("expect.json"))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default();
            // Two draws of a racing fixture needn't agree, whatever is left out.
            if expect["racing"].as_bool().unwrap_or(false) {
                return None;
            }
            let side = |key| expect["size"][key].as_u64().unwrap_or(16) as u32;
            Some((
                dir.display().to_string(),
                dir.join("project.json"),
                (side("width"), side("height")),
            ))
        })
        .collect();
    for name in ["demo", "large"].into_iter().filter(|name| asked_for(name)) {
        let path = repo_root().join(format!("fixtures/perf/{name}.json"));
        projects.push((name.to_owned(), path, (64, 64)));
    }
    let gate = Gate::open();
    let outcomes = spread(&projects, |renderer, (_, path, size)| {
        compare_through_changes(renderer, path, *size, &gate)
    })
    .expect("a renderer starts, as it did for the check");
    let failures: Vec<String> = projects
        .iter()
        .zip(outcomes)
        .filter_map(|((name, _, _), outcome)| match outcome {
            Ok(Outcome::Reused) => {
                println!("REUSED leaving {name}");
                None
            }
            Ok(Outcome::Passed(_) | Outcome::Skipped(_)) => None,
            Err(e) => Some(format!("{name}: {e}")),
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn compare_through_changes(
    renderer: &mut Renderer,
    path: &Path,
    size: (u32, u32),
    gate: &Gate,
) -> Result<Outcome, String> {
    let text = read_text(path)?;
    let project_json: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let mut media = HashMap::new();
    for asset in project_json["assets"].as_array().into_iter().flatten() {
        // The native renderer takes neither audio nor video.
        if asset["kind"].as_str() != Some("image") {
            return Ok(Outcome::Skipped(
                "the native renderer takes neither audio nor video".to_owned(),
            ));
        }
        let id = asset["id"].as_str().ok_or("an asset has no id")?;
        let bytes = image_bytes(asset)?;
        media.insert(id.to_owned(), bytes);
    }
    let project = GraphProject::from_json(&text).map_err(|e| format!("project: {e}"))?;
    let graph_plan = GraphModel::new(project)
        .generate_with(&editor_options())
        .map_err(|e| format!("codegen: {e}"))?
        .plan;
    let wire = render_plan_wire_json(&graph_plan);
    let shaders = shaders_from_render(&wire).map_err(|e| e.to_string())?;
    let (plan, program) = to_player_plan(&graph_plan).map_err(|e| e.to_string())?;
    let plan_json = serde_json::to_vec(&plan).map_err(|e| e.to_string())?;
    let program_json = serde_json::to_vec(&program).map_err(|e| e.to_string())?;
    let shaders_json = wire.to_string();
    let assets = gpu_passes::media_digest(&media);
    let size_text = format!("{size:?}");
    let key = gate.key(
        "leaving",
        &path.display().to_string(),
        &[
            ("project", text.as_bytes()),
            ("size", size_text.as_bytes()),
            ("assets", assets.as_bytes()),
            ("plan", plan_json.as_slice()),
            ("frame-program", program_json.as_slice()),
            ("shaders", shaders_json.as_bytes()),
        ],
        false,
    );
    if gate.store.reuse(&key) {
        return Ok(Outcome::Reused);
    }
    let uniforms = plan.uniforms.clone();
    let player = Player::load(plan, program).map_err(|code| format!("load: code {code}"))?;
    let mut compile = |player| {
        renderer
            .compile(PlanInput {
                player,
                shaders: shaders.clone(),
                media: media.clone(),
                videos: HashSet::new(),
            })
            .map_err(|e| e.to_string())
    };
    let mut full = compile(player.fork())?;
    full.set_draw_all(true);
    full.set_alias(false);
    let mut plans = [compile(player)?, full];

    let srgb = ColourSpace::Srgb;
    let p3 = ColourSpace::DisplayP3;
    let wide = (size.0 * 2, size.1);
    let mut draw = |step: &str,
                    plans: &mut [_; 2],
                    frame: u32,
                    canvas: (u32, u32),
                    colour: ColourSpace,
                    presented: bool|
     -> Result<(), String> {
        let mut seen = Vec::new();
        for plan in plans {
            renderer
                .draw(
                    plan,
                    FrameRequest {
                        inputs: FrameInputs {
                            time: f64::from(frame) / 60.0,
                            delta: 1.0 / 60.0,
                            frame: f64::from(frame),
                        },
                        canvas,
                        colour,
                        present: presented.then_some(Present {
                            to: PresentTo::Readback,
                            colour,
                            premultiply: false,
                            held: false,
                        }),
                        exact_media: true,
                        surface: None,
                    },
                )
                .map_err(|e| format!("{step}: {e}"))?;
            let id = plan.target().ok_or("no target")?;
            let texture = plan.texture(id).ok_or("no target texture")?;
            let floats = renderer.read_floats(texture).map_err(|e| e.to_string())?;
            let bytes = match plan.presented() {
                Some(id) => {
                    let texture = plan.texture(id).ok_or("no readback texture")?;
                    renderer.read_rgba8(texture).map_err(|e| e.to_string())?
                }
                None => Vec::new(),
            };
            let bits: Vec<u32> = floats.iter().map(|v| v.to_bits()).collect();
            seen.push((bits, bytes));
        }
        match seen[0] == seen[1] {
            true => Ok(()),
            false => Err(format!("differs at {step}")),
        }
    };

    for frame in [0, 1, 1, 2, 2, 3] {
        draw("frames", &mut plans, frame, size, srgb, false)?;
    }
    for (name, values) in uniforms.iter().take(12) {
        let changed: Vec<f64> = values.iter().map(|v| v + 1.0).collect();
        for plan in &mut plans {
            plan.update_uniforms(vec![(name.clone(), changed.clone())]);
        }
        for frame in [3, 3, 4] {
            draw(name, &mut plans, frame, size, srgb, false)?;
        }
    }
    for (step, canvas, colour) in [
        ("canvas", wide, srgb),
        ("canvas back", size, srgb),
        ("display p3", size, p3),
        ("srgb", size, srgb),
    ] {
        for frame in [4, 4, 5] {
            draw(step, &mut plans, frame, canvas, colour, false)?;
        }
    }
    for frame in [5, 5, 6] {
        draw("present", &mut plans, frame, size, srgb, true)?;
    }
    for frame in [2, 2, 3, 0, 0, 1, 2] {
        draw("seek", &mut plans, frame, size, srgb, false)?;
    }
    gate.store
        .record(&key)
        .map_err(|e| format!("the pass store: {e}"))?;
    Ok(Outcome::Passed(String::new()))
}
