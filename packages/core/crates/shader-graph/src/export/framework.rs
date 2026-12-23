//! The frameworks a component export can wrap its element in: the enumeration,
//! and the table of what each targets, is tested with, and writes. The wrappers
//! themselves are `export/<framework>.rs`, dispatched from `mod.rs`.

use serde::{Deserialize, Serialize};

/// A framework a component export wraps its element in.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ts_rs::TS, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Framework {
    Svelte,
    React,
    Vue,
    Angular,
    Solid,
    Preact,
}

/// What the editor shows of a framework.
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct FrameworkInfo {
    pub id: Framework,
    /// The framework's name, such as `React`.
    pub label: String,
    /// The major version the wrapper targets, as shown: `19`, or `3.5` for Vue.
    pub target: String,
    /// The packages the wrapper is tested with, each as `name version`, such as `react 19.3.1`.
    pub tested: Vec<String>,
    /// Whether the wrapper can be written in JavaScript.
    pub javascript: bool,
}

/// One row of the table. The file names use `{tag}` for the tag and `{class}` for the class name.
struct Entry {
    framework: Framework,
    label: &'static str,
    target: &'static str,
    tested: &'static [&'static str],
    /// The wrapper's file in TypeScript.
    typescript: &'static str,
    /// The wrapper's file in JavaScript; `None` when the framework has no JavaScript form.
    javascript: Option<&'static str>,
}

const ENTRIES: &[Entry] = &[
    Entry {
        framework: Framework::Svelte,
        label: "Svelte",
        target: "5",
        tested: &["svelte 5.63.0"],
        typescript: "{class}.svelte",
        javascript: Some("{class}.svelte"),
    },
    Entry {
        framework: Framework::React,
        label: "React",
        target: "19",
        tested: &[
            "react 19.3.1",
            "react-dom 19.3.1",
            "@types/react 19.3.4",
            "@types/react-dom 19.3.0",
        ],
        typescript: "{class}.tsx",
        javascript: Some("{class}.jsx"),
    },
    Entry {
        framework: Framework::Vue,
        label: "Vue",
        target: "3.5",
        tested: &["vue 3.5.48"],
        typescript: "{class}.ts",
        javascript: Some("{class}.js"),
    },
    Entry {
        framework: Framework::Angular,
        label: "Angular",
        target: "22",
        tested: &[
            "@angular/core 22.3.4",
            "@angular/common 22.3.4",
            "@angular/compiler 22.3.4",
            "@angular/compiler-cli 22.3.4",
            "@angular/platform-browser 22.3.4",
            "rxjs 7.8.2",
            "typescript 6.0.3",
        ],
        typescript: "{tag}.component.ts",
        javascript: None,
    },
    Entry {
        framework: Framework::Solid,
        label: "Solid",
        target: "2",
        tested: &[
            "solid-js 2.0.6",
            "@solidjs/web 2.0.6",
            "@solidjs/compiler 2.0.5",
        ],
        typescript: "{class}.tsx",
        javascript: Some("{class}.jsx"),
    },
    Entry {
        framework: Framework::Preact,
        label: "Preact",
        target: "11",
        tested: &["preact 11.3.0"],
        typescript: "{class}.tsx",
        javascript: Some("{class}.jsx"),
    },
];

fn entry(framework: Framework) -> &'static Entry {
    ENTRIES
        .iter()
        .find(|entry| entry.framework == framework)
        .expect("every framework has a row in the table")
}

impl Framework {
    /// The framework's name, such as `React`.
    pub fn label(self) -> &'static str {
        entry(self).label
    }

    /// Whether the wrapper can be written in JavaScript.
    pub fn has_javascript(self) -> bool {
        entry(self).javascript.is_some()
    }

    /// The file the wrapper is written to, in the language the element is in.
    pub(crate) fn file_name(self, tag: &str, class: &str, typed: bool) -> Option<String> {
        let row = entry(self);
        let pattern = if typed {
            Some(row.typescript)
        } else {
            row.javascript
        }?;
        Some(pattern.replace("{tag}", tag).replace("{class}", class))
    }
}

/// Every framework a component export can wrap its element in, in the order the editor lists them.
pub fn frameworks() -> Vec<FrameworkInfo> {
    ENTRIES
        .iter()
        .map(|row| FrameworkInfo {
            id: row.framework,
            label: row.label.to_owned(),
            target: row.target.to_owned(),
            tested: row.tested.iter().map(|t| (*t).to_owned()).collect(),
            javascript: row.javascript.is_some(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_has_each_framework_once() {
        let listed = frameworks();
        assert_eq!(listed.len(), 6);
        for framework in [
            Framework::Svelte,
            Framework::React,
            Framework::Vue,
            Framework::Angular,
            Framework::Solid,
            Framework::Preact,
        ] {
            assert_eq!(
                listed.iter().filter(|info| info.id == framework).count(),
                1,
                "{framework:?}"
            );
        }
    }

    #[test]
    fn angular_has_no_javascript_form() {
        let angular = frameworks()
            .into_iter()
            .find(|info| info.id == Framework::Angular)
            .expect("Angular is listed");
        assert!(!angular.javascript);
        assert_eq!(
            Framework::Angular.file_name("my-shader", "MyShader", false),
            None
        );
        assert_eq!(
            Framework::Angular
                .file_name("my-shader", "MyShader", true)
                .as_deref(),
            Some("my-shader.component.ts")
        );
    }

    #[test]
    fn file_names_follow_the_language() {
        assert_eq!(
            Framework::React.file_name("t", "MyShader", true).as_deref(),
            Some("MyShader.tsx")
        );
        assert_eq!(
            Framework::React
                .file_name("t", "MyShader", false)
                .as_deref(),
            Some("MyShader.jsx")
        );
    }
}
