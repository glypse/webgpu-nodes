//! The Custom Element export over the shared fixtures: every project that
//! runs exports in both languages and both renderers, its files parse, and a
//! project a renderer can't run is refused with the reasons.

use std::fs;
use std::path::{Path, PathBuf};

use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_span::SourceType;
use shader_graph::export::{ExportError, ExportOptions, Language, Renderer};
use shader_graph::graph::{GraphModel, GraphProject};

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
    }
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
    let mut exported = 0;
    for (name, text) in projects() {
        let project =
            GraphProject::from_json(&text).unwrap_or_else(|e| panic!("{name} doesn't load: {e:?}"));
        let model = GraphModel::new(project);
        for renderers in [
            vec![Renderer::Webgpu],
            vec![Renderer::Webgpu, Renderer::Webgl2],
        ] {
            for language in [Language::Typescript, Language::Javascript] {
                match model.export_project(&options(&renderers, language)) {
                    Ok(export) => {
                        exported += 1;
                        let names: Vec<&str> =
                            export.files.iter().map(|f| f.path.as_str()).collect();
                        let (project_file, element_file) = match language {
                            Language::Typescript => ("project.ts", "element.ts"),
                            Language::Javascript => ("project.js", "element.js"),
                        };
                        assert_eq!(names, [project_file, element_file], "{name}");
                        let source_type = match language {
                            Language::Typescript => SourceType::ts(),
                            Language::Javascript => SourceType::mjs(),
                        };
                        for file in &export.files {
                            parses(
                                &format!("{name}/{}", file.path),
                                &file.contents,
                                source_type,
                            );
                        }
                    }
                    Err(ExportError::Incompatible(found)) => {
                        assert!(!found.is_empty(), "{name}");
                        for i in &found {
                            let asked = renderers.contains(&Renderer::Webgl2);
                            assert!(
                                asked || i.target != shader_graph::compatibility::Target::WebGl2,
                                "{name} refused for WebGL 2 without asking for it"
                            );
                        }
                    }
                    Err(other) => panic!("{name} doesn't export: {other}"),
                }
            }
        }
    }
    assert!(exported > 100, "only {exported} exports");
}

#[test]
fn the_element_names_its_class_and_tag() {
    let text = fs::read_to_string(repo_root().join("fixtures/props/root-interface/project.json"))
        .expect("the props fixture");
    let model = GraphModel::new(GraphProject::from_json(&text).expect("loads"));
    let export = model
        .export_project(&options(
            &[Renderer::Webgpu, Renderer::Webgl2],
            Language::Typescript,
        ))
        .expect("exports");
    let element = &export.files[1].contents;
    assert!(
        element.contains("export class TestShader extends Base"),
        "{element}"
    );
    assert!(element.contains("customElements.define(\"test-shader\", TestShader)"));
    assert!(element.contains("\"test-shader\": TestShader;"));
    let project = &export.files[0].contents;
    assert!(project.contains("export const project: ExportedProject"));
    assert!(project.contains("export const frame ="));
    assert!(project.contains("frameDependencies,") || project.contains("frameDependencies"));
    if let Some(dir) = std::env::var_os("EXPORT_DUMP") {
        let dir = std::path::PathBuf::from(dir);
        fs::create_dir_all(&dir).expect("the dump directory can be made");
        for file in &export.files {
            fs::write(dir.join(&file.path), &file.contents).expect("written");
        }
    }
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
