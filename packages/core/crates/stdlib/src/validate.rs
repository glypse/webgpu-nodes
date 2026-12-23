//! Compiling every group the way a node of it is used, and checking the WGSL.

use std::collections::BTreeMap;
use std::thread;

use shader_graph::graph::{
    FRAG_OUTPUT, GraphDocument, GraphModel, GraphNode, IdSource, NODE_GROUP, Point,
};
use shader_graph::types::{InputValue, WgslType};

use crate::build::BuiltGroup;
use crate::layout::{alias, project_of};

/// More combinations than this of a group's enum values and types are left unchecked.
const MAX_COMBINATIONS: usize = 4096;

/// Every combination of the values of `choices`, by key.
fn combinations<T: Clone>(choices: &[(String, Vec<T>)]) -> Vec<BTreeMap<String, T>> {
    let mut result = vec![BTreeMap::new()];
    for (key, values) in choices {
        result = result
            .into_iter()
            .flat_map(|combo| {
                values.iter().map(move |value| {
                    let mut next: BTreeMap<String, T> = combo.clone();
                    next.insert(key.clone(), value.clone());
                    next
                })
            })
            .collect();
    }
    result
}

#[derive(Debug, thiserror::Error)]
pub enum WgslError {
    #[error("{0}")]
    Parse(String),
    #[error("{0}")]
    Invalid(String),
}

/// naga's verdict on `code`.
pub fn check_wgsl(code: &str) -> Result<(), WgslError> {
    let module =
        naga::front::wgsl::parse_str(code).map_err(|e| WgslError::Parse(e.emit_to_string(code)))?;
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .map(drop)
    .map_err(|e| WgslError::Invalid(format!("{e:?}")))
}

/// The root of a project using the group `group`: one node of it, with
/// `values` and `types` set, its outputs summed into the fragment output.
/// Those in `buffers` are read by an element, a buffer being no value to sum.
fn root_using(
    group: &BuiltGroup,
    outputs: &[&str],
    buffers: &[&str],
    values: &BTreeMap<String, i64>,
    types: &BTreeMap<String, WgslType>,
) -> GraphDocument {
    let mut root = GraphDocument::from_parts(
        vec![GraphNode::new("frag-output", FRAG_OUTPUT, Point::default())],
        Vec::new(),
    );
    let out = root.nodes()[0].id.clone();
    let mut instance = GraphNode::new("instance", NODE_GROUP, Point::default());
    instance.group = Some(shader_graph::graph::GroupRef {
        definition_ref: alias(group),
        locked: true,
    });
    instance.data.values.extend(
        values
            .iter()
            .map(|(k, v)| (k.clone(), InputValue::from(*v))),
    );
    instance
        .data
        .types
        .extend(types.iter().map(|(k, v)| (k.clone(), *v)));
    let instance_id = instance.id.clone();
    root.add_node(instance);
    let outputs: Vec<(String, &str)> = outputs
        .iter()
        .map(|&handle| {
            if !buffers.contains(&handle) {
                return (instance_id.clone(), handle);
            }
            let read = format!("read-{handle}");
            root.add_node(GraphNode::new(
                read.clone(),
                "read-buffer",
                Point::default(),
            ));
            let edge = shader_graph::graph::Connection::new(&instance_id, handle, &read, "buffer");
            root.add_edge(edge.into_edge(format!("edge-{read}")));
            (read, "value")
        })
        .collect();
    let target = if let [(source, only)] = outputs.as_slice() {
        let edge = shader_graph::graph::Connection::new(source, *only, &out, "color");
        root.add_edge(edge.into_edge("edge-out".to_owned()));
        return root;
    } else {
        root.add_node(GraphNode::new("sum", "add", Point::default()));
        "sum"
    };
    for (source, handle) in &outputs {
        let edge = shader_graph::graph::Connection::new(source, *handle, target, "operands");
        root.add_edge(edge.into_edge(format!("edge-sum-{source}-{handle}")));
    }
    root.add_edge(
        shader_graph::graph::Connection::new(target, "result", &out, "color")
            .into_edge("edge-result".to_owned()),
    );
    root
}

/// One combination of a group's enum values and type variables.
type Combo<'a> = (&'a BTreeMap<String, i64>, &'a BTreeMap<String, WgslType>);

/// One compiled case of a group: the enum values and type variables it was
/// built with, and the WGSL of each pass, or why it didn't compile.
pub struct Case {
    pub context: String,
    pub passes: Result<Vec<String>, String>,
}

/// Every case of `group`, each a node of it compiled with one combination of
/// its enum values and its variables' types. `None` when there are too many
/// combinations to check.
pub fn cases(groups: &[BuiltGroup], group: &BuiltGroup) -> Option<Vec<Case>> {
    let output_handles = group.outputs();
    let outputs: Vec<&str> = output_handles.iter().map(|(_, h)| h.as_str()).collect();
    let enums: Vec<(String, Vec<i64>)> = group
        .entry
        .definition
        .inputs
        .iter()
        .filter_map(|h| {
            let variants = h.variants.as_ref()?;
            Some((h.id.clone(), variants.iter().map(|v| v.value).collect()))
        })
        .collect();
    let variables: Vec<(String, Vec<WgslType>)> = group
        .entry
        .definition
        .type_variables
        .iter()
        .map(|v| (v.id.clone(), v.types.clone()))
        .collect();
    let (value_combos, type_combos) = (combinations(&enums), combinations(&variables));
    if value_combos.len() * type_combos.len() > MAX_COMBINATIONS {
        return None;
    }
    let replaced: Vec<&str> = groups.iter().map(|g| g.id.as_str()).collect();
    let buffers = buffer_outputs(groups, group, &outputs, &replaced);
    let combos: Vec<Combo<'_>> = value_combos
        .iter()
        .flat_map(|values| type_combos.iter().map(move |types| (values, types)))
        .collect();
    let workers = thread::available_parallelism().map_or(1, usize::from);
    let chunk = combos.len().div_ceil(workers).max(1);
    let (outputs, buffers) = (&outputs, &buffers);
    let replaced = &replaced;
    Some(thread::scope(|scope| {
        let handles: Vec<_> = combos
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    let mut model = GraphModel::with_ids_replacing(
                        project_of(groups, None),
                        IdSource::Random,
                        replaced,
                    );
                    part.iter()
                        .map(|&(values, types)| {
                            model.replace_root_for_types(root_using(
                                group, outputs, buffers, values, types,
                            ));
                            case_of(&model, group, values, types)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().expect("a case compiles"))
            .collect()
    }))
}

/// The outputs of `group` that carry a buffer, declared as one or by what feeds them.
fn buffer_outputs<'a>(
    groups: &[BuiltGroup],
    group: &BuiltGroup,
    outputs: &[&'a str],
    replaced: &[&str],
) -> Vec<&'a str> {
    let mut model =
        GraphModel::with_ids_replacing(project_of(groups, None), IdSource::Random, replaced);
    let root = root_using(group, &[], &[], &BTreeMap::new(), &BTreeMap::new());
    let instance = root
        .nodes()
        .iter()
        .find(|n| n.node_type == NODE_GROUP)
        .map(|n| n.id.clone());
    model.replace_root_for_types(root);
    outputs
        .iter()
        .copied()
        .filter(|handle| {
            instance.as_deref().is_some_and(|id| {
                model
                    .resolve_output_handle_type_at(id, handle, &[])
                    .is_buffer()
            })
        })
        .collect()
}

/// `group`'s case for one combination of its enum values and variable types, compiled by `model`.
fn case_of(
    model: &GraphModel,
    group: &BuiltGroup,
    values: &BTreeMap<String, i64>,
    types: &BTreeMap<String, WgslType>,
) -> Case {
    let context = format!(
        "{}, enums {:?}, types {:?}",
        group.id,
        values.values().collect::<Vec<_>>(),
        types.values().map(|t| t.id()).collect::<Vec<_>>()
    );
    let passes = match model.generate() {
        Ok(program) => Ok(shader_graph::codegen::plan_passes(&program.plan.passes)
            .iter()
            .map(|pass| pass.program.code().to_owned())
            .collect()),
        Err(e) => Err(e.to_string()),
    };
    Case { context, passes }
}

/// Compile a node of each of `checked`, with every combination of its enum
/// values and its variables' types, and validate the WGSL. `groups` are all
/// the groups built, which the checked ones may call. Returns the problems.
pub fn validate_groups(groups: &[BuiltGroup], checked: &[&str]) -> Vec<String> {
    let mut problems = Vec::new();
    for group in groups.iter().filter(|g| checked.contains(&g.id.as_str())) {
        let Some(cases) = cases(groups, group) else {
            problems.push(format!(
                "{}: too many combinations of enum values and types to check",
                group.id
            ));
            continue;
        };
        for case in cases {
            match case.passes {
                Ok(codes) => {
                    for code in codes {
                        if let Err(e) = check_wgsl(&code) {
                            problems.push(format!("{}: {e}", case.context));
                        }
                    }
                }
                Err(e) => problems.push(format!("{}: {e}", case.context)),
            }
        }
    }
    problems
}
