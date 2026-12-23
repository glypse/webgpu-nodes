//! Compiling every group the way a node of it is used, and checking the WGSL.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread;

use shader_graph::graph::{
    FRAG_OUTPUT, GraphDocument, GraphModel, GraphNode, IdSource, NODE_GROUP, Point,
};
use shader_graph::types::{InputValue, WgslType};

use crate::build::BuiltGroup;
use crate::layout::{alias, project_of};

/// Past this many combinations of a group's enum values and types, only every
/// pair of them is compiled.
const MAX_COMBINATIONS: usize = 4096;

/// Two choices with more values than this each aren't paired: a group with two
/// such lists hands each to the same helper, which is covered alone.
const MAX_PAIRED: usize = 16;

/// The cases to compile for choices of `sizes` values each, a value's index a
/// choice: every combination up to `limit` of them, else a set in which every
/// value, and every pair of values of two choices, occurs.
fn cover(sizes: &[usize], limit: usize) -> Vec<Vec<usize>> {
    let count = sizes
        .iter()
        .try_fold(1usize, |total, &size| total.checked_mul(size));
    if sizes.len() < 2 || count.is_some_and(|count| count <= limit) {
        return sizes.iter().fold(vec![Vec::new()], |cases, &size| {
            cases
                .iter()
                .flat_map(|case| {
                    (0..size).map(move |value| {
                        let mut next = case.clone();
                        next.push(value);
                        next
                    })
                })
                .collect()
        });
    }
    pairs(sizes)
}

/// Cases holding every pair of values of two choices, built greedily: each
/// starts from a pair no case has yet, and every other choice takes the value
/// that adds the most such pairs.
fn pairs(sizes: &[usize]) -> Vec<Vec<usize>> {
    let mut open: BTreeSet<[(usize, usize); 2]> = BTreeSet::new();
    for (i, &first) in sizes.iter().enumerate() {
        for (j, &second) in sizes.iter().enumerate().skip(i + 1) {
            if first > MAX_PAIRED && second > MAX_PAIRED {
                continue;
            }
            for a in 0..first {
                open.extend((0..second).map(|b| [(i, a), (j, b)]));
            }
        }
    }
    let mut cases: Vec<Vec<usize>> = Vec::new();
    while let Some(&[(i, a), (j, b)]) = open.first() {
        let mut case: Vec<Option<usize>> = vec![None; sizes.len()];
        (case[i], case[j]) = (Some(a), Some(b));
        for k in 0..sizes.len() {
            if case[k].is_some() {
                continue;
            }
            let gain = |value: usize| {
                case.iter()
                    .enumerate()
                    .filter_map(|(other, &chosen)| Some((other, chosen?)))
                    .filter(|&(other, chosen)| {
                        let mut pair = [(k, value), (other, chosen)];
                        pair.sort_unstable();
                        open.contains(&pair)
                    })
                    .count()
            };
            // Ties go to a value that moves from case to case, so that three or
            // more choices are not always met at their first values.
            let turn = (cases.len() + k) % sizes[k];
            case[k] = (0..sizes[k])
                .map(|offset| (turn + offset) % sizes[k])
                .min_by_key(|&value| Reverse(gain(value)));
        }
        let case: Vec<usize> = case.into_iter().flatten().collect();
        for (i, &a) in case.iter().enumerate() {
            for (j, &b) in case.iter().enumerate().skip(i + 1) {
                open.remove(&[(i, a), (j, b)]);
            }
        }
        cases.push(case);
    }
    cases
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

/// One compiled case of a group: the enum values and type variables it was
/// built with, and its passes or why it didn't compile.
pub struct Case {
    pub context: String,
    pub passes: Result<Vec<Arc<Pass>>, String>,
}

impl Case {
    /// What's wrong with the case, if anything.
    pub fn problems(&self) -> Vec<String> {
        let found: Vec<&str> = match &self.passes {
            Ok(passes) => passes.iter().filter_map(|pass| pass.invalid()).collect(),
            Err(e) => vec![e],
        };
        found
            .into_iter()
            .map(|e| format!("{}: {e}", self.context))
            .collect()
    }
}

/// The WGSL of a pass, one for all the cases it's the same in.
pub struct Pass {
    pub code: Arc<str>,
    invalid: OnceLock<Option<String>>,
}

impl Pass {
    /// What naga says is wrong with it, found once.
    fn invalid(&self) -> Option<&str> {
        self.invalid
            .get_or_init(|| check_wgsl(&self.code).err().map(|e| e.to_string()))
            .as_deref()
    }
}

/// Every distinct pass compiled so far: cases of a group share most of theirs.
#[derive(Default)]
struct Passes(Mutex<HashMap<Arc<str>, Arc<Pass>>>);

impl Passes {
    /// The pass of `code`, validated.
    fn of(&self, code: &str) -> Arc<Pass> {
        let pass = {
            let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            match known.get(code) {
                Some(pass) => pass.clone(),
                None => {
                    let code: Arc<str> = code.into();
                    let pass = Arc::new(Pass {
                        code: code.clone(),
                        invalid: OnceLock::new(),
                    });
                    known.insert(code, pass.clone());
                    pass
                }
            }
        };
        pass.invalid();
        pass
    }
}

/// What `cases_of_all` compiles for one group, before any model is built.
struct CasePlan {
    outputs: Vec<String>,
    combos: Vec<(BTreeMap<String, i64>, BTreeMap<String, WgslType>)>,
}

impl CasePlan {
    fn of(group: &BuiltGroup) -> Self {
        let outputs = group
            .outputs()
            .into_iter()
            .map(|(_, handle)| handle)
            .collect();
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
        let sizes: Vec<usize> = enums
            .iter()
            .map(|(_, values)| values.len())
            .chain(variables.iter().map(|(_, types)| types.len()))
            .collect();
        let combos = cover(&sizes, MAX_COMBINATIONS)
            .into_iter()
            .map(|case| {
                let (values, types) = case.split_at(enums.len());
                let values = enums.iter().zip(values);
                let types = variables.iter().zip(types);
                (
                    values.map(|((id, of), &i)| (id.clone(), of[i])).collect(),
                    types.map(|((id, of), &i)| (id.clone(), of[i])).collect(),
                )
            })
            .collect();
        Self { outputs, combos }
    }
}

/// The cases of each of `targets`, each a node of it compiled with one combination
/// of its enum values and its variables' types: all of them, or for a group with
/// too many, enough that every pair occurs.
/// Every core takes the next case from a shared counter and compiles it with a
/// model of its own, built once for all the targets.
pub fn cases_of_all(groups: &[BuiltGroup], targets: &[&BuiltGroup]) -> Vec<Vec<Case>> {
    let replaced: Vec<&str> = groups.iter().map(|g| g.id.as_str()).collect();
    let plans: Vec<CasePlan> = targets.iter().map(|group| CasePlan::of(group)).collect();
    let work: Vec<(usize, usize)> = plans
        .iter()
        .enumerate()
        .flat_map(|(t, plan)| (0..plan.combos.len()).map(move |c| (t, c)))
        .collect();
    let next = AtomicUsize::new(0);
    let passes = Passes::default();
    let workers = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(work.len())
        .max(1);
    let (plans, work, replaced, next, passes) = (&plans, &work, &replaced, &next, &passes);
    let mut done: Vec<(usize, usize, Case)> = thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(move || {
                    let mut model = GraphModel::with_ids_replacing(
                        project_of(groups, None),
                        IdSource::Random,
                        replaced,
                    );
                    let outputs: Vec<Vec<&str>> = plans
                        .iter()
                        .map(|plan| plan.outputs.iter().map(String::as_str).collect())
                        .collect();
                    let mut buffers: Vec<Option<Vec<&str>>> = vec![None; targets.len()];
                    let mut compiled = Vec::new();
                    while let Some(&(t, c)) = work.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let (group, plan) = (targets[t], &plans[t]);
                        let buffered = buffers[t]
                            .get_or_insert_with(|| buffer_outputs(&mut model, group, &outputs[t]));
                        let (values, types) = &plan.combos[c];
                        model.replace_root_for_types(root_using(
                            group,
                            &outputs[t],
                            buffered,
                            values,
                            types,
                        ));
                        compiled.push((t, c, case_of(&model, group, values, types, passes)));
                    }
                    compiled
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().expect("a case compiles"))
            .collect()
    });
    done.sort_by_key(|&(t, c, _)| (t, c));
    let mut result: Vec<Vec<Case>> = plans
        .iter()
        .map(|plan| Vec::with_capacity(plan.combos.len()))
        .collect();
    for (t, _, case) in done {
        result[t].push(case);
    }
    result
}

/// The outputs of `group` that carry a buffer, declared as one or by what feeds them.
fn buffer_outputs<'a>(
    model: &mut GraphModel,
    group: &BuiltGroup,
    outputs: &[&'a str],
) -> Vec<&'a str> {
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
    known: &Passes,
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
            .map(|pass| known.of(pass.program.code()))
            .collect()),
        Err(e) => Err(e.to_string()),
    };
    Case { context, passes }
}

/// Compile a node of each of `checked` for each of its cases, and validate the WGSL. `groups` are all
/// the groups built, which the checked ones may call. Returns the problems.
pub fn validate_groups(groups: &[BuiltGroup], checked: &[&str]) -> Vec<String> {
    let targets: Vec<&BuiltGroup> = groups
        .iter()
        .filter(|g| checked.contains(&g.id.as_str()))
        .collect();
    cases_of_all(groups, &targets)
        .iter()
        .flatten()
        .flat_map(Case::problems)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn covers(sizes: &[usize], cases: &[Vec<usize>]) -> bool {
        sizes.iter().enumerate().all(|(i, &first)| {
            (0..first).all(|a| {
                cases.iter().any(|case| case[i] == a)
                    && sizes.iter().enumerate().skip(i + 1).all(|(j, &second)| {
                        (0..second).all(|b| cases.iter().any(|case| case[i] == a && case[j] == b))
                    })
            })
        })
    }

    #[test]
    fn few_combinations_are_all_compiled() {
        let cases = cover(&[3, 2, 4], 24);
        let distinct: BTreeSet<&Vec<usize>> = cases.iter().collect();
        assert_eq!((cases.len(), distinct.len()), (24, 24));
        assert_eq!(cover(&[], 24), [Vec::<usize>::new()]);
        assert_eq!(cover(&[30], 24).len(), 30);
    }

    #[test]
    fn choices_over_the_paired_limit_are_not_paired_together() {
        let sizes = [40, 40, 3];
        let cases = cover(&sizes, 0);
        for (i, &size) in sizes.iter().enumerate() {
            for a in 0..size {
                assert!(cases.iter().any(|case| case[i] == a), "{i}={a}");
            }
        }
        for a in 0..40 {
            for b in 0..3 {
                assert!(cases.iter().any(|case| case[0] == a && case[2] == b));
                assert!(cases.iter().any(|case| case[1] == a && case[2] == b));
            }
        }
        assert!(cases.len() < 40 * 40);
    }

    #[test]
    fn many_combinations_are_covered_in_pairs() {
        let shapes: [&[usize]; 4] = [
            &[9, 2, 2, 6, 2, 2, 6, 2, 2, 2],
            &[2, 3],
            &[7, 7, 7, 7, 7],
            &[2; 70],
        ];
        for sizes in shapes {
            let cases = cover(sizes, 0);
            assert!(covers(sizes, &cases), "{sizes:?}");
            assert!(
                cases
                    .iter()
                    .all(|case| case.iter().zip(sizes).all(|(value, size)| value < size))
            );
            assert_eq!(cases, cover(sizes, 0));
        }
        assert!(cover(shapes[0], 0).len() < 150);
    }
}
