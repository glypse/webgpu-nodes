//! The props of an exported project: the root's interface inputs as named,
//! typed properties, each with the binding a player writes it through.

use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::{Value, json};

use crate::codegen::RenderPlan;
use crate::graph::{GROUP_INPUT, GraphProject};
use crate::types::{EnumVariant, GroupHandleDef, HandleType, InputValue, ScalarKind, WgslType};

/// Names the player's own members take, which a prop can't shadow.
const RESERVED: [&str; 10] = [
    "playing",
    "time",
    "renderer",
    "drawnWith",
    "pixelRatio",
    "maxPixels",
    "touch",
    "play",
    "pause",
    "seek",
];

#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
#[ts(optional_fields)]
pub struct PropsSchema {
    pub props: Vec<Prop>,
}

#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
#[ts(optional_fields)]
pub struct Prop {
    /// A JavaScript identifier, unique among the props and not a playback member.
    pub name: String,
    /// The kebab-case attribute a Custom Element reflects a scalar prop to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attribute: Option<String>,
    pub label: String,
    #[serde(rename = "type")]
    pub ty: PropType,
    /// A number, a boolean, an array of numbers for a vector, or an enum's name.
    #[ts(type = "number | boolean | number[] | string")]
    pub default: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    pub binding: PropBinding,
}

#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PropType {
    /// A number or bool, or a vector of them, by its WGSL type name.
    Value { ty: String },
    /// A vec3f or vec4f edited as a colour.
    Colour { ty: String },
    /// One of the enum's variants, by name.
    Enum { variants: Vec<PropVariant> },
}

#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PropVariant {
    pub name: String,
    /// What the shader compiles the variant to.
    pub value: i64,
}

/// How a prop reaches the GPU.
#[derive(Clone, Debug, PartialEq, Serialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PropBinding {
    /// A field of the uniform block `name`, written as `components` f32 values;
    /// a bool is 0 or 1. Enums are compiled, never uniforms.
    Uniform { name: String, components: usize },
    /// Compiled into the shader: changing it needs the project exported again.
    Compiled,
    /// No pass of the plan reads it.
    Unused,
}

/// The props of `plan`, the root's render plan with its root inputs as uniforms.
pub fn of_plan(project: &GraphProject, plan: &RenderPlan) -> PropsSchema {
    let root = project.root();
    let group_inputs: BTreeSet<&str> = root
        .nodes()
        .iter()
        .filter(|n| n.is(GROUP_INPUT))
        .map(|n| n.id.as_str())
        .collect();
    let mut taken = BTreeSet::new();
    let props = root
        .inputs
        .iter()
        .filter_map(|handle| {
            let HandleType::Fixed(wgsl) = handle.ty else {
                return None;
            };
            let uniform = plan.uniform_inputs.iter().find(|(_, input)| {
                *input.input == *handle.id && group_inputs.contains(&*input.node)
            });
            let binding = if handle.variants.is_some() || handle.compiled == Some(true) {
                PropBinding::Compiled
            } else {
                match uniform {
                    Some((name, _)) => PropBinding::Uniform {
                        name: plan.frame.names.name(*name).to_string(),
                        components: wgsl.components(),
                    },
                    None => PropBinding::Unused,
                }
            };
            let name = unique_name(&camel_case(&handle.label), &mut taken);
            let value = root.defaults.get(&handle.id);
            let ty = prop_type(handle, wgsl);
            Some(Prop {
                attribute: scalar_attribute(&name, &ty),
                label: handle.label.clone(),
                default: default_value(wgsl, &ty, value),
                min: handle.min,
                max: handle.max,
                binding,
                name,
                ty,
            })
        })
        .collect();
    PropsSchema { props }
}

fn prop_type(handle: &GroupHandleDef, ty: WgslType) -> PropType {
    match &handle.variants {
        Some(variants) if ty != WgslType::Bool => PropType::Enum {
            variants: variants.iter().map(prop_variant).collect(),
        },
        _ if handle.display.is_some() && matches!(ty, WgslType::Vec3f | WgslType::Vec4f) => {
            PropType::Colour {
                ty: ty.id().to_owned(),
            }
        }
        _ => PropType::Value {
            ty: ty.id().to_owned(),
        },
    }
}

fn prop_variant(variant: &EnumVariant) -> PropVariant {
    PropVariant {
        name: variant.label.clone(),
        value: variant.value,
    }
}

/// A camelCase identifier from a label: its ASCII letters and digits, the
/// first word lowercase and the rest capitalised. Labels without any become
/// `input`, and a leading digit gets an `input` prefix.
fn camel_case(label: &str) -> String {
    let mut out = String::new();
    for word in label
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        if out.is_empty() {
            out.push_str(&word.to_ascii_lowercase());
        } else {
            let mut chars = word.chars();
            if let Some(first) = chars.next() {
                out.push(first.to_ascii_uppercase());
                out.push_str(&chars.as_str().to_ascii_lowercase());
            }
        }
    }
    if out.is_empty() {
        return "input".to_owned();
    }
    if out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert_str(0, "input");
    }
    out
}

/// `base`, or `base` with the first free number from 2 after it, which
/// `RESERVED` and the names already taken don't take.
fn unique_name(base: &str, taken: &mut BTreeSet<String>) -> String {
    let mut name = base.to_owned();
    let mut n = 2;
    while RESERVED.contains(&name.as_str()) || taken.contains(&name) {
        name = format!("{base}{n}");
        n += 1;
    }
    taken.insert(name.clone());
    name
}

/// The attribute of a scalar prop: its name in kebab-case.
fn scalar_attribute(name: &str, ty: &PropType) -> Option<String> {
    let PropType::Value { ty } = ty else {
        return None;
    };
    if !matches!(ty.as_str(), "f32" | "i32" | "u32" | "bool") {
        return None;
    }
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    Some(out)
}

fn default_value(wgsl: WgslType, ty: &PropType, value: Option<&InputValue>) -> Value {
    let component = |i: usize| value.map_or(0.0, |v| v.component(i));
    if let PropType::Enum { variants } = ty {
        let picked = value.map_or(0, InputValue::as_i64);
        return variants
            .iter()
            .find(|v| v.value == picked)
            .or(variants.first())
            .map_or(Value::Null, |v| json!(v.name));
    }
    let components = wgsl.components();
    let number = |i: usize| -> Value {
        if wgsl.kind() == ScalarKind::Bool {
            json!(component(i) != 0.0)
        } else {
            json!(component(i))
        }
    };
    if components == 1 {
        number(0)
    } else {
        Value::Array((0..components).map(number).collect())
    }
}
