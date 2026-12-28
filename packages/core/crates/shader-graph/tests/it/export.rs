//! The Custom Element export over the shared fixtures: every project that
//! runs exports in both languages and both renderers, its element parses, its
//! `project.bin` reads back as the plan, shaders and props it was written from,
//! and a project a renderer can't run is refused with the reasons.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use base64::Engine as _;
use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_span::SourceType;
use player_plan::file::{File, META, PLAN, RENDER};
use shader_graph::codegen::{ShaderOptions, editable_scopes, render_plan_wire_json};
use shader_graph::export::{
    Export, ExportContents, ExportError, ExportMode, ExportOptions, InlinePlayer, Language,
    PROJECT_FILE, Renderer,
};
use shader_graph::graph::{Connection, FRAG_OUTPUT, GraphModel, GraphProject, Point};
use shader_graph::library;
use shader_graph::props;
use shader_graph::types::InputValue;

use crate::common::on_every_core;

/// The text of an export's file.
fn text_of(contents: &ExportContents) -> &str {
    match contents {
        ExportContents::Text { text } => text,
        ExportContents::Base64 { .. } => panic!("expected text"),
    }
}

/// The bytes of an export's file.
fn bytes(contents: &ExportContents) -> Vec<u8> {
    match contents {
        ExportContents::Base64 { base64 } => base64::prelude::BASE64_STANDARD
            .decode(base64)
            .expect("valid base64"),
        ExportContents::Text { .. } => panic!("expected bytes"),
    }
}

/// The `player_plan::file` container inside an export's file, which is deflated behind `WGNZ`.
fn container(contents: &ExportContents) -> Vec<u8> {
    let packed = bytes(contents);
    assert_eq!(&packed[..4], b"WGNZ", "the file has its magic");
    let mut out = Vec::new();
    flate2::read::DeflateDecoder::new(&packed[4..])
        .read_to_end(&mut out)
        .expect("inflates");
    out
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

/// Every fixture project: the GPU scenes, the props, the compatibility cases and the demo.
fn projects() -> Vec<(String, String)> {
    let root = repo_root();
    let mut found = Vec::new();
    for dir in ["gpu", "props", "compatibility"] {
        let mut entries: Vec<PathBuf> = fs::read_dir(root.join("fixtures").join(dir))
            .expect("the fixture folder is there")
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.join("project.json").is_file())
            .collect();
        entries.sort();
        for entry in entries {
            let name = entry
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let text = fs::read_to_string(entry.join("project.json")).expect("project.json");
            found.push((format!("{dir}/{name}"), text));
        }
    }
    found.push((
        "perf/demo".to_owned(),
        fs::read_to_string(root.join("fixtures/perf/demo.json")).expect("the demo is there"),
    ));
    found
}

fn options(renderers: &[Renderer], language: Language) -> ExportOptions {
    ExportOptions {
        tag: "test-shader".to_owned(),
        renderers: renderers.to_vec(),
        language,
        mode: ExportMode::Npm,
        framework: None,
        touch: None,
    }
}

/// The import specifier the element takes its class from: the package entry for
/// the renderers, or the bundled element.
fn element_specifier(mode: ExportMode, renderers: &[Renderer]) -> &'static str {
    match (mode, renderers) {
        (ExportMode::Inline, _) => "./player/js/element.js",
        (ExportMode::Npm, [Renderer::Webgpu]) => "$player/element/webgpu",
        (ExportMode::Npm, [Renderer::Webgl2]) => "$player/element/webgl2",
        (ExportMode::Npm, _) => "$player/element",
    }
}

fn load(path: &str) -> GraphModel {
    let text = fs::read_to_string(repo_root().join(path)).expect("the fixture");
    GraphModel::new(GraphProject::from_json(&text).expect("loads"))
}

fn parses(file: &str, source: &str, source_type: SourceType) {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, source_type).parse();
    assert!(
        parsed.diagnostics.is_empty(),
        "{file} doesn't parse: {:?}",
        parsed.diagnostics.first()
    );
}

#[test]
fn every_fixture_exports_or_is_refused_with_its_reasons() {
    let exported = AtomicUsize::new(0);
    let with_assets = AtomicUsize::new(0);
    on_every_core(&projects(), |(name, text)| {
        let project =
            GraphProject::from_json(text).unwrap_or_else(|e| panic!("{name} doesn't load: {e:?}"));
        let model = GraphModel::new(project);
        for renderers in [
            vec![Renderer::Webgpu],
            vec![Renderer::Webgpu, Renderer::Webgl2],
        ] {
            for language in [Language::Typescript, Language::Javascript] {
                for mode in [ExportMode::Npm, ExportMode::Inline] {
                    let asked = ExportOptions {
                        mode,
                        ..options(&renderers, language)
                    };
                    match model.export_project(&asked) {
                        Ok(export) => {
                            exported.fetch_add(1, Ordering::Relaxed);
                            with_assets.fetch_add(
                                usize::from(!export.assets.is_empty()),
                                Ordering::Relaxed,
                            );
                            let (element_file, source_type) = match language {
                                Language::Typescript => ("test-shader.ts", SourceType::ts()),
                                Language::Javascript => ("test-shader.js", SourceType::mjs()),
                            };
                            let names: Vec<&str> =
                                export.files.iter().map(|f| f.path.as_str()).collect();
                            assert_eq!(names, [PROJECT_FILE, element_file], "{name}");
                            let element = text_of(&export.files[1].contents);
                            let specifier = element_specifier(mode, &renderers);
                            // JavaScript has no type-only specifiers, so the import is the class alone.
                            let import = match language {
                                Language::Typescript => format!(
                                    "import {{ ShaderElement as Base, type PropsSchema }} from \"{specifier}\";"
                                ),
                                Language::Javascript => {
                                    format!(
                                        "import {{ ShaderElement as Base }} from \"{specifier}\";"
                                    )
                                }
                            };
                            assert!(
                                element.contains(&import),
                                "{name} doesn't import the element in {mode:?} mode: {element}"
                            );
                            match mode {
                                ExportMode::Npm => assert!(
                                    element.contains(
                                        "import playerCoreUrl from \"$player/wasm/base\";"
                                    ),
                                    "{name} doesn't import the base tier"
                                ),
                                ExportMode::Inline => assert!(
                                    element.contains(
                                        "new URL(\"./player/wasm/player-core.wasm\", import.meta.url).href"
                                    ),
                                    "{name} doesn't name the base binary"
                                ),
                            }
                            assert!(!element.contains("static tier"), "{name}: {element}");
                            match language {
                                Language::Typescript => {
                                    assert!(!element.contains("@override"), "{name}");
                                    assert!(!element.contains("@type"), "{name}");
                                }
                                Language::Javascript => {
                                    assert!(!element.contains("/**\n */"), "{name}: {element}");
                                    assert!(!element.contains("/** */"), "{name}: {element}");
                                }
                            }
                            assert_eq!(
                                export.player.is_some(),
                                mode == ExportMode::Inline,
                                "{name}"
                            );
                            parses(&format!("{name}/{element_file}"), element, source_type);
                            if export.assets.is_empty() {
                                assert!(!element.contains("assetUrls"), "{name}: {element}");
                            }
                            for asset in &export.assets {
                                let path = format!("assets/{}", asset.file);
                                let entry = format!(
                                    "\"{path}\": new URL(\"./{path}\", import.meta.url).href"
                                );
                                assert!(element.contains(&entry), "{name}: {element}");
                            }
                            check_project_file(name, &model, &renderers, &export);
                        }
                        Err(ExportError::Incompatible(found)) => {
                            assert!(!found.is_empty(), "{name}");
                            for i in &found {
                                let asked = renderers.contains(&Renderer::Webgl2);
                                assert!(
                                    asked
                                        || i.target != shader_graph::compatibility::Target::WebGl2,
                                    "{name} refused for WebGL 2 without asking for it"
                                );
                            }
                        }
                        Err(other) => panic!("{name} doesn't export: {other}"),
                    }
                }
            }
        }
    });
    let (exported, with_assets) = (exported.into_inner(), with_assets.into_inner());
    assert!(exported > 100, "only {exported} exports");
    assert!(with_assets > 0, "no export with assets was checked");
}

fn check_project_file(name: &str, model: &GraphModel, renderers: &[Renderer], export: &Export) {
    let wants_gl = renderers.contains(&Renderer::Webgl2);
    let shader = ShaderOptions {
        no_folding: false,
        no_hoisting: false,
        glsl: wants_gl,
        uniform_scopes: editable_scopes(model.project()),
        interface_only: false,
    };
    let plan = model.render_plan(&shader).expect("plans");
    let data = container(&export.files[0].contents);
    let file = File::read(&data).unwrap_or_else(|e| panic!("{name}: {e:?}"));

    // The names are shortened in the file, so the sections are compared by shape rather than by value.
    let plan_section = file.section(PLAN).expect("a plan section");
    let _: (player_plan::Plan, frame_ir::Program) =
        postcard::from_bytes(plan_section).unwrap_or_else(|e| panic!("{name}: {e}"));

    let render: serde_json::Value =
        serde_json::from_slice(file.section(RENDER).expect("a render section")).expect("JSON");
    let expected = render_plan_wire_json(&plan.plan);
    // The player keeps the resources it reads a format of, and no other.
    let kept = expected["resources"].as_array().map(|resources| {
        resources
            .iter()
            .filter(|r| matches!(r["kind"].as_str(), Some("transient" | "state" | "loop")))
            .count()
    });
    assert_eq!(
        render["resources"].as_array().map(Vec::len),
        kept,
        "{name}: resources"
    );
    assert_eq!(
        render["passes"].as_array().map(Vec::len),
        expected["passes"].as_array().map(Vec::len),
        "{name}: passes"
    );

    let meta: serde_json::Value =
        serde_json::from_slice(file.section(META).expect("a meta section")).expect("JSON");
    let props = props::of_plan(model.project(), &plan.plan);
    let attributes = |props: &serde_json::Value| -> Vec<serde_json::Value> {
        props["props"]
            .as_array()
            .expect("props")
            .iter()
            .map(|p| p["attribute"].clone())
            .collect()
    };
    assert_eq!(
        attributes(&meta["props"]),
        attributes(&serde_json::to_value(&props).expect("props")),
        "{name}"
    );
    assert_eq!(
        meta["renderers"].as_array().map(Vec::len),
        Some(renderers.len()),
        "{name}"
    );
    for asset in &export.assets {
        assert_eq!(
            meta["assets"][&asset.id],
            format!("assets/{}", asset.file),
            "{name}"
        );
    }
}

#[test]
fn the_element_names_its_class_and_tag() {
    let element_text = |contents: &ExportContents| text_of(contents).to_owned();
    let text = fs::read_to_string(repo_root().join("fixtures/props/root-interface/project.json"))
        .expect("the props fixture");
    let model = GraphModel::new(GraphProject::from_json(&text).expect("loads"));
    let export = model
        .export_project(&options(
            &[Renderer::Webgpu, Renderer::Webgl2],
            Language::Typescript,
        ))
        .expect("exports");
    let element = element_text(&export.files[1].contents);
    assert!(
        element.contains("export class TestShader extends Base"),
        "{element}"
    );
    assert!(export.player.is_none());
    assert!(element.contains("customElements.define(\"test-shader\", TestShader)"));
    assert!(element.contains("\"test-shader\": TestShader;"));
    assert!(element.contains("new URL(\"./project.bin\", import.meta.url).href"));
    assert!(!element.contains("ExportedProject"));
    if let Some(dir) = std::env::var_os("EXPORT_DUMP") {
        let dir = std::path::PathBuf::from(dir);
        fs::create_dir_all(&dir).expect("the dump directory can be made");
        for file in &export.files {
            match &file.contents {
                ExportContents::Text { text } => fs::write(dir.join(&file.path), text),
                ExportContents::Base64 { .. } => {
                    fs::write(dir.join(&file.path), bytes(&file.contents))
                }
            }
            .expect("written");
        }
    }
}

#[test]
fn a_project_file_of_a_newer_major_version_is_refused_by_the_reader() {
    let text = fs::read_to_string(repo_root().join("fixtures/props/root-interface/project.json"))
        .expect("the props fixture");
    let model = GraphModel::new(GraphProject::from_json(&text).expect("loads"));
    let export = model
        .export_project(&options(&[Renderer::Webgpu], Language::Typescript))
        .expect("exports");
    let mut data = container(&export.files[0].contents);
    data[4..6].copy_from_slice(&(player_plan::file::MAJOR + 1).to_le_bytes());
    assert!(matches!(
        File::read(&data),
        Err(player_plan::file::FileError::NewerMajor { .. })
    ));
}

#[test]
fn a_project_a_renderer_cant_run_is_refused() {
    let root = repo_root().join("fixtures/compatibility");
    let colour = fs::read_to_string(root.join("color-targets/project.json")).expect("fixture");
    let model = GraphModel::new(GraphProject::from_json(&colour).expect("loads"));
    assert!(
        model
            .export_project(&options(&[Renderer::Webgpu], Language::Typescript))
            .is_ok()
    );
    match model.export_project(&options(&[Renderer::Webgl2], Language::Typescript)) {
        Err(ExportError::Incompatible(found)) => assert!(!found.is_empty()),
        other => panic!("expected a refusal, got {other:?}"),
    }

    let editor = fs::read_to_string(root.join("editor-only/project.json")).expect("fixture");
    let model = GraphModel::new(GraphProject::from_json(&editor).expect("loads"));
    assert!(matches!(
        model.export_project(&options(&[Renderer::Webgpu], Language::Typescript)),
        Err(ExportError::Incompatible(_))
    ));
}

/// The bytes a typical project's `project.bin` may take, exported for both renderers. Lower
/// them when the file shrinks.
const PROJECT_BIN_BUDGETS: [(&str, usize); 2] =
    [("gpu/flow-noise", 25_000), ("props/root-interface", 1_800)];

#[test]
fn a_typical_project_file_stays_within_its_budget() {
    for (fixture, budget) in PROJECT_BIN_BUDGETS {
        let model = load(&format!("fixtures/{fixture}/project.json"));
        let export = model
            .export_project(&options(
                &[Renderer::Webgpu, Renderer::Webgl2],
                Language::Typescript,
            ))
            .expect("exports");
        let size = bytes(&export.files[0].contents).len();
        assert!(
            size <= budget,
            "{fixture}: project.bin is {size} bytes, over its {budget}-byte budget"
        );
    }
}

#[test]
fn a_video_in_a_container_the_player_cant_decode_is_refused() {
    let text = fs::read_to_string(repo_root().join("fixtures/gpu/video-frames/project.json"))
        .expect("the video fixture");
    let export_with = |file: &str, mime: &str| {
        let mut project: serde_json::Value = serde_json::from_str(&text).expect("JSON");
        project["assets"][0]["file"] = file.into();
        project["assets"][0]["mime"] = mime.into();
        let project = GraphProject::from_json(&project.to_string()).expect("loads");
        GraphModel::new(project).export_project(&options(&[Renderer::Webgpu], Language::Typescript))
    };
    assert!(export_with("assets/videos/greys.mp4", "video/mp4").is_ok());
    match export_with("assets/videos/greys.avi", "video/x-msvideo") {
        Err(error @ ExportError::VideoContainer { .. }) => {
            let message = error.to_string();
            assert!(message.contains("\"greys\" (.avi)"), "{message}");
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn tags_follow_the_custom_element_rules() {
    let text = fs::read_to_string(repo_root().join("fixtures/props/root-interface/project.json"))
        .expect("the props fixture");
    let model = GraphModel::new(GraphProject::from_json(&text).expect("loads"));
    let try_tag = |tag: &str| {
        model.export_project(&ExportOptions {
            tag: tag.to_owned(),
            renderers: vec![Renderer::Webgpu],
            language: Language::Typescript,
            mode: ExportMode::Npm,
            framework: None,
            touch: None,
        })
    };
    for good in ["my-shader", "a.b-c_d1"] {
        assert!(try_tag(good).is_ok(), "{good}");
    }
    for bad in ["shader", "My-shader", "1-shader", "my shader", "", "-x"] {
        assert!(
            matches!(try_tag(bad), Err(ExportError::TagName(_))),
            "{bad}"
        );
    }
    assert!(matches!(
        try_tag("font-face"),
        Err(ExportError::ReservedTag(_))
    ));
}

#[test]
fn an_npm_export_imports_the_player_package_and_carries_no_player() {
    let model = load("fixtures/props/root-interface/project.json");
    let export = model
        .export_project(&options(&[Renderer::Webgpu], Language::Typescript))
        .expect("exports");
    let element = text_of(&export.files[1].contents);
    assert!(element.contains(
        "import { ShaderElement as Base, type PropsSchema } from \"$player/element/webgpu\";\nimport playerCoreUrl from \"$player/wasm/base\";"
    ), "{element}");
    assert!(
        element.contains("static override readonly playerCoreUrl = playerCoreUrl;"),
        "{element}"
    );
    assert!(!element.contains("$core"), "{element}");
    assert_eq!(export.player, None);

    let both = model
        .export_project(&options(
            &[Renderer::Webgl2, Renderer::Webgpu],
            Language::Typescript,
        ))
        .expect("exports");
    let element = text_of(&both.files[1].contents);
    assert!(element.contains("from \"$player/element\";"), "{element}");
}

#[test]
fn a_javascript_export_keeps_its_types_as_jsdoc_and_no_empty_comment() {
    let model = load("fixtures/props/root-interface/project.json");
    let export = model
        .export_project(&options(&[Renderer::Webgpu], Language::Javascript))
        .expect("exports");
    let element = text_of(&export.files[1].contents);
    assert!(element.contains("@override"), "{element}");
    assert!(
        element.contains("@type {import(\"$player/element/webgpu\").PropsSchema}"),
        "{element}"
    );
    assert!(!element.contains("/**\n */"), "{element}");
    assert!(!element.contains("/** */"), "{element}");
    assert!(!element.contains(": PropsSchema"), "{element}");
}

#[test]
fn a_typescript_export_has_no_jsdoc_type_or_override_tags() {
    let model = load("fixtures/props/root-interface/project.json");
    let export = model
        .export_project(&options(&[Renderer::Webgpu], Language::Typescript))
        .expect("exports");
    let element = text_of(&export.files[1].contents);
    assert!(!element.contains("@override"), "{element}");
    assert!(!element.contains("@type"), "{element}");
    assert!(
        element.contains("static override readonly props: PropsSchema"),
        "{element}"
    );
}

#[test]
fn an_inline_export_imports_the_bundled_player_and_names_its_binary() {
    let model = load("fixtures/props/root-interface/project.json");
    let export = model
        .export_project(&ExportOptions {
            mode: ExportMode::Inline,
            ..options(&[Renderer::Webgpu, Renderer::Webgl2], Language::Typescript)
        })
        .expect("exports");
    let element = text_of(&export.files[1].contents);
    assert!(
        element.contains(
            "import { ShaderElement as Base, type PropsSchema } from \"./player/js/element.js\";"
        ),
        "{element}"
    );
    assert!(
        element.contains(
            "static override readonly playerCoreUrl = new URL(\"./player/wasm/player-core.wasm\", import.meta.url).href;"
        ),
        "{element}"
    );
    assert!(!element.contains("$player"), "{element}");
    assert!(!element.contains("import playerCoreUrl"), "{element}");
    assert_eq!(
        export.player,
        Some(InlinePlayer {
            wasm: "player-core.wasm".to_owned(),
            video: false,
            renderers: vec![Renderer::Webgpu, Renderer::Webgl2],
        })
    );
}

#[test]
fn an_inline_export_of_a_video_project_needs_the_video_code() {
    let model = load("fixtures/gpu/video-frames/project.json");
    let export = model
        .export_project(&ExportOptions {
            mode: ExportMode::Inline,
            ..options(&[Renderer::Webgpu], Language::Typescript)
        })
        .expect("exports");
    assert_eq!(
        export.player,
        Some(InlinePlayer {
            wasm: "player-core.wasm".to_owned(),
            video: true,
            renderers: vec![Renderer::Webgpu],
        })
    );
    assert!(!export.assets.is_empty(), "the video asset is copied");
}

/// Editing a value keeps the plan made before, so the export can't take the values from it.
#[test]
fn an_export_after_an_edit_has_the_edited_values() {
    let color = library::entries()
        .iter()
        .find(|entry| entry.id == "std-color")
        .expect("the Color group");
    let socket = |label: &str, output: bool| {
        let definition = color.definition();
        let handles = if output {
            &definition.outputs
        } else {
            &definition.inputs
        };
        handles
            .iter()
            .find(|handle| handle.label == label)
            .map(|handle| handle.id.clone())
            .expect("the socket")
    };
    let mut model = GraphModel::default();
    let node = model
        .add_group_instance(&color.reference, Point::default())
        .expect("adds Color");
    let output = model
        .root()
        .nodes()
        .iter()
        .find(|node| node.is(FRAG_OUTPUT))
        .map(|node| node.id.clone())
        .expect("the output");
    assert!(model.connect(Connection::new(
        &node,
        socket("RGBA", true),
        &output,
        "color"
    )));
    let asked = options(&[Renderer::Webgpu], Language::Typescript);
    let before = model.export_project(&asked).expect("exports");
    model.set_input_value(&node, &socket("Hue", false), Some(InputValue::from(0.6)));
    let after = model.export_project(&asked).expect("exports");
    let reloaded = GraphModel::new(
        GraphProject::from_json(&model.project().to_json()).expect("the project reloads"),
    )
    .export_project(&asked)
    .expect("exports");
    let data = |export: &Export| serde_json::to_string(&export.files).expect("the files as JSON");
    assert_ne!(data(&before), data(&after));
    assert_eq!(data(&after), data(&reloaded));
}
