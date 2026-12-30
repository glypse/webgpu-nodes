//! A project exported as a Custom Element: `project.bin`, the data the player
//! loads (see `project.rs`), and `<tag>.ts`, the element class over it. Either
//! language; JavaScript is the TypeScript with its types stripped.

use base64::Engine as _;
use std::collections::BTreeSet;

mod angular;
mod element;
mod framework;
mod preact;
mod print;
mod project;

pub use project::{ExportMeta, ExportedPlan};
mod react;
mod solid;
mod svelte;
mod tag;
mod tracking;
mod vue;

pub use framework::{Framework, FrameworkInfo, frameworks};
pub use tracking::{BodyQuality, ExportPoints, ExportTracking};

use serde::{Deserialize, Serialize};

use crate::assets::{AssetFile, AssetKind};
use crate::codegen::{
    PlanNode, PlayerPlanError, RenderPlan, ResourceDecl, ShaderOptions, plan_uniforms,
};
use crate::compatibility::{self, Incompatibility, Requirement, Target, Tier};
use crate::graph::{GraphModel, GraphProject, ROOT_ID, queries::QueryError};

/// The package the element imports the player from, in an npm export. It is the
/// `$player` workspace package until it's published under its real name.
const PLAYER_PACKAGE: &str = "$player";

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ts_rs::TS, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Renderer {
    Webgpu,
    Webgl2,
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Typescript,
    Javascript,
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum ExportMode {
    /// The element imports the player from its npm package.
    Npm,
    /// The export carries the player with it, and the element imports it from there.
    Inline,
}

/// What a finger that starts on the component's canvas does. Only a project that reads Touch or
/// the Cursor has any use for `draw`.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ts_rs::TS,
    schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum TouchChoice {
    /// The page keeps scrolling from the canvas: the browser ends the finger (`pointercancel`)
    /// when it starts to scroll.
    #[default]
    Scroll,
    /// The canvas gets every move of a finger, and the page doesn't scroll from it
    /// (`touch-action: none`).
    Draw,
}

#[derive(Clone, Debug, Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExportOptions {
    /// The custom element's tag name, such as `my-shader`. The file of the element is `<tag>.ts`
    /// and its class is the tag's name in PascalCase.
    pub tag: String,
    pub renderers: Vec<Renderer>,
    pub language: Language,
    pub mode: ExportMode,
    /// The framework the export also writes a component for, over the element: its wrapper file
    /// is beside the element. Absent, the export writes the element alone.
    pub framework: Option<Framework>,
    /// What a finger on the canvas does, the element's `touch` unless the page sets the
    /// attribute: `scroll` when absent.
    #[serde(default)]
    #[ts(optional)]
    pub touch: Option<TouchChoice>,
}

/// The file the project's data is written to, beside the element.
pub const PROJECT_FILE: &str = "project.bin";

/// A file of the export: text, or the bytes of `project.bin`.
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS, schemars::JsonSchema)]
#[ts(optional_fields)]
pub struct ExportFile {
    pub path: String,
    pub contents: ExportContents,
    /// Set when the text is still to be printed, as this says: an export made without the
    /// `print` feature (the editor's) leaves printing to the page's module of its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub print: Option<PrintMode>,
}

/// What a generated module is printed as (see the `export-print` crate).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum PrintMode {
    /// TypeScript, parsed and printed again.
    Typescript,
    /// JavaScript: the TypeScript printed, then with its types removed.
    Javascript,
}

#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(tag = "encoding", rename_all = "lowercase")]
pub enum ExportContents {
    Text { text: String },
    Base64 { base64: String },
}

/// A project asset the export reads: the caller copies its bytes to `assets/<file>`.
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExportAsset {
    pub id: String,
    pub file: String,
}

/// What an inline export carries of the player, beside its element. The caller
/// copies the player's inline bundle for this variant into the export: its element
/// at `player/js/element.js`, and `player/wasm/<wasm>`, the export's one binary.
/// Nothing here is written by the export itself.
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InlinePlayer {
    /// The tier's binary file name, such as `player-core.wasm` or `player-core-compute-cpu.wasm`.
    pub wasm: String,
    /// Whether an asset the export reads is a video, so the player's video code is needed.
    pub video: bool,
    /// The renderers the bundled element was built with.
    pub renderers: Vec<Renderer>,
}

#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS, schemars::JsonSchema)]
pub struct Export {
    pub files: Vec<ExportFile>,
    pub assets: Vec<ExportAsset>,
    /// The player an inline export carries; `None` for npm, which imports the player's package.
    pub player: Option<InlinePlayer>,
    /// The tracking the export carries; `None` when the plan has no tracker.
    pub tracking: Option<ExportTracking>,
}

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error(
        "\"{0}\" isn't a custom element name: it needs a lowercase letter first, a hyphen, and only lowercase letters, digits, `-`, `.` and `_`"
    )]
    TagName(String),
    #[error("\"{0}\" is reserved as a custom element name")]
    ReservedTag(String),
    #[error("the prop \"{0}\" has the name of an element member; rename its label")]
    PropName(String),
    #[error(
        "\"{0}\" can't be the tag of a Svelte component: Svelte reads a dot in a tag as a member of a component"
    )]
    SvelteTag(String),
    #[error("{0} can't be written in JavaScript: its component needs TypeScript")]
    NoJavaScript(String),
    #[error("choose at least one renderer")]
    NoRenderer,
    #[error("the project can't be exported: {}", reasons(.0))]
    Incompatible(Vec<Incompatibility>),
    #[error("the WebGL 2 shader of pass \"{pass}\" doesn't translate: {message}")]
    Glsl { pass: String, message: String },
    #[error("the export couldn't be serialised: {0}")]
    Json(#[from] serde_json::Error),
    #[error("the export couldn't be encoded: {0}")]
    Encode(#[from] postcard::Error),
    #[error("the render plan couldn't be made: {0}")]
    Plan(#[from] QueryError),
    #[error("the player's plan couldn't be made: {0}")]
    PlayerPlan(#[from] PlayerPlanError),
    #[error("the generated {file} doesn't parse: {message}")]
    Parse { file: String, message: String },
    #[error("the assets \"{first}\" and \"{second}\" are both written as {file}")]
    AssetFile {
        first: String,
        second: String,
        file: String,
    },
    #[error(
        "the video \"{name}\" ({container}) can't be decoded: the element decodes MP4, QuickTime (.mov), WebM and Matroska (.mkv) only"
    )]
    VideoContainer { name: String, container: String },
}
fn reasons(found: &[Incompatibility]) -> String {
    found
        .iter()
        .map(|i| {
            let target = match i.target {
                Target::WebGl2 => "WebGL 2",
                Target::Component => "a Custom Element",
            };
            let reason = match &i.requirement {
                Requirement::ColorTargets { count } => {
                    format!("a pass writes {count} colour targets")
                }
                Requirement::WgslBuiltin { name } => format!("Custom WGSL calls {name}"),
                Requirement::TextureSamplers => {
                    "Custom WGSL samples one texture with two samplers".to_owned()
                }
                Requirement::EditorOnly => "a developer node runs only in the editor".to_owned(),
                Requirement::Compute => "the project draws with compute passes".to_owned(),
                Requirement::CpuTier => "the project runs nodes on the CPU".to_owned(),
                Requirement::Audio => {
                    "the project reads audio, which exports don't carry yet".to_owned()
                }
            };
            let nodes: Vec<&str> = i.nodes.iter().map(|n| n.node.as_str()).collect();
            format!(
                "{target} can't run it ({reason}; nodes {})",
                nodes.join(", ")
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// The shader options an export plans its project with: the root's props are
/// its only uniforms, and every other value is compiled in. `glsl` asks for the
/// WebGL 2 translation of each pass.
pub fn plan_options(glsl: bool) -> ShaderOptions {
    ShaderOptions {
        glsl,
        uniform_scopes: vec![ROOT_ID.to_owned()],
        interface_only: true,
        no_folding: false,
        no_hoisting: false,
    }
}

impl GraphModel {
    /// The export of the project, planned the way the editor draws it. The
    /// element only writes the root's inputs (the props), so the root's unlinked
    /// values are the only uniforms: every other definition is compiled in, as a
    /// locked one is.
    pub fn export_project(&self, options: &ExportOptions) -> Result<Export, ExportError> {
        let shader = plan_options(options.renderers.contains(&Renderer::Webgl2));
        // A plan made before an edit holds the values it was made with.
        let mut plan = self.render_plan(&shader)?.plan.clone();
        plan.uniforms = plan_uniforms(&plan, self.project());
        export(self.project(), &plan, options)
    }
}

/// Exports `plan`, which must have been made with GLSL when WebGL 2 is among the renderers.
pub fn export(
    project: &GraphProject,
    plan: &RenderPlan,
    options: &ExportOptions,
) -> Result<Export, ExportError> {
    let tag = tag::validate(&options.tag)?;
    let class = tag::class_name(tag);
    let typed = options.language == Language::Typescript;
    let wrapper_file = match options.framework {
        None => None,
        Some(framework) => {
            if !typed && !framework.has_javascript() {
                return Err(ExportError::NoJavaScript(framework.label().to_owned()));
            }
            framework.file_name(tag, &class, typed)
        }
    };
    let mut renderers: Vec<Renderer> = Vec::new();
    for renderer in &options.renderers {
        if !renderers.contains(renderer) {
            renderers.push(*renderer);
        }
    }
    if renderers.is_empty() {
        return Err(ExportError::NoRenderer);
    }
    let webgl2 = renderers.contains(&Renderer::Webgl2);

    let blockers: Vec<Incompatibility> = compatibility::of_plan(plan)
        .into_iter()
        .filter(|i| i.target == Target::Component || (webgl2 && i.target == Target::WebGl2))
        .collect();
    if !blockers.is_empty() {
        return Err(ExportError::Incompatible(blockers));
    }
    if webgl2 {
        for pass in plan.flat_passes() {
            // A compute pass is a blocker of WebGL2 (see `compatibility`), so it has no GLSL to check.
            let Some(program) = pass.program.render() else {
                continue;
            };
            match &program.glsl {
                Some(Ok(_)) => {}
                Some(Err(message)) => {
                    return Err(ExportError::Glsl {
                        pass: pass.id.clone(),
                        message: message.clone(),
                    });
                }
                None => {
                    return Err(ExportError::Glsl {
                        pass: pass.id.clone(),
                        message: "the plan was made without GLSL".to_owned(),
                    });
                }
            }
        }
    }

    let props = crate::props::of_plan(project, plan);
    let assets = export_assets(project, plan)?;
    let (data, trackers) = project::file(project, plan, &props, &renderers, &assets)?;
    let tracking = tracking::of(&trackers);
    let tier = Tier::covering(&compatibility::tier_requirements(plan));
    let wasm = player_wasm(tier);
    let (entry, core, player) = match options.mode {
        ExportMode::Npm => (
            npm_entry(&renderers),
            element::PlayerCore::Package(tier),
            None,
        ),
        ExportMode::Inline => (
            "./player/js/element.js".to_owned(),
            element::PlayerCore::File(wasm.clone()),
            Some(InlinePlayer {
                wasm,
                video: assets.iter().any(|a| a.kind == AssetKind::Video),
                renderers: renderers.clone(),
            }),
        ),
    };
    let element_ts = element::source(
        tag,
        &class,
        &props,
        &core,
        &assets,
        tracking.as_ref(),
        typed,
        &element::Entry {
            module: &entry,
            touch: options.touch.unwrap_or_default(),
        },
    )?;
    let wrapper = match (options.framework, wrapper_file) {
        (Some(framework), Some(path)) => {
            let text = match framework {
                Framework::Svelte => svelte::source(tag, &props, typed)?,
                Framework::React => react::source(tag, &class, &props, typed)?,
                Framework::Vue => vue::source(tag, &class, &props, typed)?,
                Framework::Angular => angular::source(tag, &class, &props, typed)?,
                Framework::Solid => solid::source(tag, &class, &props, typed)?,
                Framework::Preact => preact::source(tag, &class, &props, typed)?,
            };
            // Only Vue's TypeScript wrapper is printed: the others are written out as they are.
            let print = (framework == Framework::Vue && typed).then_some(PrintMode::Typescript);
            Some((path, text, print))
        }
        _ => None,
    };

    let (element_file, element_print) = match options.language {
        Language::Typescript => (format!("{tag}.ts"), PrintMode::Typescript),
        Language::Javascript => (format!("{tag}.js"), PrintMode::Javascript),
    };
    let mut files = vec![
        ExportFile {
            path: PROJECT_FILE.to_owned(),
            contents: ExportContents::Base64 {
                base64: base64::prelude::BASE64_STANDARD.encode(&data),
            },
            print: None,
        },
        ExportFile {
            path: element_file,
            contents: ExportContents::Text { text: element_ts },
            print: Some(element_print),
        },
    ];
    if let Some((path, text, print)) = wrapper {
        files.push(ExportFile {
            path,
            contents: ExportContents::Text { text },
            print,
        });
    }
    let mut export = Export {
        files,
        assets: assets
            .into_iter()
            .map(|a| ExportAsset {
                id: a.id,
                file: a.file,
            })
            .collect(),
        player,
        tracking: tracking.map(|t| t.export),
    };
    print_files(&mut export.files)?;
    Ok(export)
}

/// Prints the files that ask for it. Without the `print` feature they stay as written, each
/// with its `print` set, for a printer of the caller's own (the editor's WebAssembly module).
#[cfg(feature = "print")]
fn print_files(files: &mut [ExportFile]) -> Result<(), ExportError> {
    for file in files {
        let (Some(mode), ExportContents::Text { text }) = (file.print.take(), &mut file.contents)
        else {
            continue;
        };
        let mode = match mode {
            PrintMode::Typescript => export_print::Mode::Typescript,
            PrintMode::Javascript => export_print::Mode::Javascript,
        };
        *text =
            export_print::print(&file.path, text, mode).map_err(|message| ExportError::Parse {
                file: file.path.clone(),
                message,
            })?;
    }
    Ok(())
}

#[cfg(not(feature = "print"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the signature of the printing build"
)]
fn print_files(_: &mut [ExportFile]) -> Result<(), ExportError> {
    Ok(())
}

/// The package entry an npm element imports its class from, for `renderers` (deduplicated,
/// non-empty): the entry with one renderer, or the one with both.
fn npm_entry(renderers: &[Renderer]) -> String {
    let entry = match renderers {
        [Renderer::Webgpu] => "/webgpu",
        [Renderer::Webgl2] => "/webgl2",
        _ => "",
    };
    format!("{PLAYER_PACKAGE}/element{entry}")
}

/// The name of the player binary for `tier`: `player-core.wasm` for the base tier,
/// and `player-core-<tier>.wasm` for the others.
fn player_wasm(tier: Tier) -> String {
    match tier {
        Tier::Base => "player-core.wasm".to_owned(),
        other => format!("player-core-{}.wasm", other.name()),
    }
}

/// The path of an asset's file in the export, relative to `project.bin`: the key of the asset in
/// the metadata and in the element's `assetUrls`.
pub(super) fn asset_path(file: &str) -> String {
    format!("assets/{file}")
}

/// A project asset the plan reads, with the name of its file under `assets/`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AssetFileName {
    pub id: String,
    pub file: String,
    pub kind: AssetKind,
}

/// The ids of the resources the passes and copies of `nodes` read, loops included.
fn read_resources(nodes: &[PlanNode], read: &mut BTreeSet<String>) {
    for node in nodes {
        match node {
            PlanNode::Pass(pass) => read.extend(pass.reads.iter().cloned()),
            PlanNode::Copy(copy) => {
                read.extend(copy.source.iter().cloned());
                read.extend(copy.keep.iter().map(|(id, _)| id.clone()));
            }
            PlanNode::Loop(looped) => {
                read_resources(&looped.start, read);
                read_resources(&looped.body, read);
                read_resources(&looped.next, read);
            }
        }
    }
}

/// The assets the export carries: the media some pass or copy reads. A picture only trackers read
/// is left out: they take its size and duration, and its points, from the export's points file.
fn export_assets(
    project: &GraphProject,
    plan: &RenderPlan,
) -> Result<Vec<AssetFileName>, ExportError> {
    let mut read = BTreeSet::new();
    read_resources(&plan.passes, &mut read);
    let mut found: Vec<AssetFileName> = Vec::new();
    for resource in &plan.resources {
        let ResourceDecl::Media { id, asset, .. } = resource else {
            continue;
        };
        if !read.contains(id) || found.iter().any(|f| &f.id == asset) {
            continue;
        }
        let Some(file) = project.assets.iter().find(|a| a.id() == asset) else {
            continue;
        };
        let kind = file.kind();
        let name = file
            .file_info()
            .file
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_owned();
        if let Some(other) = found.iter().find(|f| f.file == name) {
            return Err(ExportError::AssetFile {
                first: other.id.clone(),
                second: asset.clone(),
                file: name,
            });
        }
        let info = file.file_info();
        if kind == AssetKind::Video
            && let Some(container) = unsupported_video_container(info)
        {
            return Err(ExportError::VideoContainer {
                name: info.name.clone(),
                container,
            });
        }
        found.push(AssetFileName {
            id: asset.clone(),
            file: name,
            kind,
        });
    }
    Ok(found)
}

/// The label of a video's container when the player can't decode it, else `None`. The file's
/// extension names the container when it has one, its MIME type otherwise.
fn unsupported_video_container(file: &AssetFile) -> Option<String> {
    let extension = file
        .file
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase());
    let decodes = match &extension {
        Some(extension) => matches!(extension.as_str(), "mp4" | "mov" | "webm" | "mkv"),
        None => matches!(
            file.mime.as_str(),
            "video/mp4" | "video/quicktime" | "video/webm" | "video/x-matroska"
        ),
    };
    if decodes {
        return None;
    }
    Some(match extension {
        Some(extension) => format!(".{extension}"),
        None => file.mime.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The props fixture, exported with the given framework and language.
    fn props_export(
        tag: &str,
        language: Language,
        framework: Option<Framework>,
    ) -> Result<Export, ExportError> {
        let project: GraphProject = serde_json::from_str(include_str!(
            "../../../../../../fixtures/props/root-interface/project.json"
        ))
        .unwrap();
        GraphModel::new(project).export_project(&ExportOptions {
            tag: tag.to_owned(),
            renderers: vec![Renderer::Webgpu, Renderer::Webgl2],
            language,
            mode: ExportMode::Npm,
            framework,
            touch: None,
        })
    }

    fn component<'a>(export: &'a Export, file: &str) -> Option<&'a str> {
        export
            .files
            .iter()
            .find(|f| f.path == file)
            .and_then(|f| match &f.contents {
                ExportContents::Text { text } => Some(text.as_str()),
                ExportContents::Base64 { .. } => None,
            })
    }

    #[test]
    fn the_svelte_component_is_written_only_with_the_option() {
        let without = props_export("root-interface", Language::Typescript, None).unwrap();
        assert!(component(&without, "RootInterface.svelte").is_none());
        let with = props_export(
            "root-interface",
            Language::Typescript,
            Some(Framework::Svelte),
        )
        .unwrap();
        let text = component(&with, "RootInterface.svelte").expect("the component is written");
        assert!(text.contains("<script lang=\"ts\">"));
        assert!(text.contains("import \"./root-interface.js\";"));
        assert!(text.contains("<root-interface "));
        assert!(text.contains("</root-interface>"));
        assert!(text.contains("export function play()"));
        assert!(text.contains("export function pause()"));
        assert!(text.contains("export function seek(t: number)"));
        assert!(text.contains("{@render children?.()}"));
    }

    #[test]
    fn the_svelte_component_has_each_prop() {
        let export = props_export(
            "root-interface",
            Language::Typescript,
            Some(Framework::Svelte),
        )
        .unwrap();
        let text = component(&export, "RootInterface.svelte").unwrap();
        // The uniform props are the component's; `mode` is compiled into the shader, fixed at export.
        for name in ["gain", "tint"] {
            assert!(text.contains(&format!("\t\t{name}?: ")), "{name} is typed");
            assert!(
                text.contains(&format!("\t{name}={{{name}}}")),
                "{name} is set"
            );
        }
        assert!(!text.contains("\t\tmode"), "mode is compiled, not a prop");
    }

    #[test]
    fn the_javascript_component_documents_its_props_as_jsdoc() {
        let export = props_export(
            "root-interface",
            Language::Javascript,
            Some(Framework::Svelte),
        )
        .unwrap();
        let text = component(&export, "RootInterface.svelte").unwrap();
        assert!(text.starts_with("<!-- Generated by webgpu-nodes"));
        assert!(text.contains("<script>\n"));
        assert!(text.contains("@property {number} [gain]"));
        assert!(text.contains("import \"./root-interface.js\";"));
        assert!(!text.contains(": Props"));
    }

    #[test]
    fn a_tag_with_a_dot_has_no_svelte_component() {
        let refused = props_export("my.shader-x", Language::Typescript, Some(Framework::Svelte));
        assert!(matches!(refused, Err(ExportError::SvelteTag(tag)) if tag == "my.shader-x"));
    }

    #[test]
    fn an_angular_component_is_refused_in_javascript() {
        let refused = props_export(
            "root-interface",
            Language::Javascript,
            Some(Framework::Angular),
        );
        assert!(matches!(refused, Err(ExportError::NoJavaScript(label)) if label == "Angular"),);
    }

    #[test]
    fn each_tier_names_its_player_binary() {
        assert_eq!(player_wasm(Tier::Base), "player-core.wasm");
        assert_eq!(player_wasm(Tier::Compute), "player-core-compute.wasm");
        assert_eq!(player_wasm(Tier::Cpu), "player-core-cpu.wasm");
        assert_eq!(
            player_wasm(Tier::ComputeCpu),
            "player-core-compute-cpu.wasm"
        );
    }
}
