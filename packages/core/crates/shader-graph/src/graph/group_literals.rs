//! Which of a group's constants its text writes where they're read, as `5u` or
//! `vec3f(0.3)`: those that building that text makes again, as `settle` decides.

use std::collections::{HashMap, HashSet};

use crate::enums::{CASES_FAMILY, MATCH, case_value};
use crate::graph::group_order::Order;
use crate::graph::{
    DefinitionMap, GROUP_INPUT, GROUP_OUTPUT, GraphDocument, GraphProject, ROOT_ID,
};
use crate::library;
use crate::nodes::{fallback_handle_ids, resolve_descriptor};
use crate::types::{
    FeedType, HandleType, InputValue, SOCKET_TYPES, ScalarKind, Slot, TypeBindings, TypeResolver,
    WgslType, declared_types, input_family_key, literal_feed, make_type, settle, states_a_type,
    stored_components,
};
use crate::zones::{COMPUTE_OUTPUT, is_zone_input, paired_output_id, zone_items};

#[derive(Default)]
pub(crate) struct Carried {
    /// The constants written where they're read, by node index: with their type,
    /// or as a plain number where what's linked beside them decides it.
    pub constants: HashMap<usize, Option<WgslType>>,
    /// The type to write a stored value with, by node index and input: beside a
    /// constant, a value must state the same kind.
    pub stored: HashMap<(usize, String), WgslType>,
}

/// Node types whose literal operands the text folds into a value, so a constant
/// is only written in one that has a link besides.
const FOLDED: &[&str] = &[
    "add", "mul", "sub", "div", "mod", "negate", "not", "abs", "sign", "floor", "ceil", "fract",
    "sqrt", "sin", "cos", "exp", "log", "min", "max", "pow", "to-float", "to-int", "to-uint",
];
/// Node types a literal can't be written in.
const NEVER: &[&str] = &["declare", "reroute", "separate-vector"];

/// A constant's value, as its Declare node holds it.
pub(crate) fn constant_value(order: &Order<'_>, i: usize) -> Option<(WgslType, InputValue)> {
    let node = &order.nodes[i];
    if node.node_type != "declare"
        || node.data.label.is_some()
        || node.data.hide_unlinked.is_some()
        || node.data.name.is_some()
        || !node.data.settings.is_empty()
        || node.data.types.len() != 1
        || !order.incoming[i].is_empty()
    {
        return None;
    }
    let ty = *node.data.types.get("declare")?;
    let value = order.declared_value(i).ok()?;
    let negative_zero = stored_components(&value).any(|s| {
        let n = s.as_f64();
        n == 0.0 && n.is_sign_negative()
    });
    let held = ["x", "y", "z", "w"]
        .iter()
        .take_while(|c| node.data.values.contains_key(**c))
        .count();
    (ty.is_value() && held >= ty.components() && !negative_zero).then_some((ty, value))
}

/// A project of `doc` as its root and the groups it calls, to resolve its types in.
pub(crate) fn standalone<'d>(
    doc: &GraphDocument,
    lookup: &dyn Fn(&str) -> Option<&'d GraphDocument>,
) -> GraphProject {
    let mut definitions = DefinitionMap::default();
    let mut pending: Vec<&str> = doc
        .nodes()
        .iter()
        .filter_map(|n| n.definition_ref())
        .collect();
    while let Some(reference) = pending.pop() {
        if !definitions.contains_key(reference)
            && let Some(definition) = lookup(reference)
                .or_else(|| library::entry_for_ref(reference).map(|e| e.definition().as_ref()))
        {
            pending.extend(definition.nodes().iter().filter_map(|n| n.definition_ref()));
            definitions.insert(reference.to_owned(), definition.clone());
        }
    }
    definitions.insert(ROOT_ID.to_owned(), doc.clone());
    GraphProject::from_definitions(definitions)
}

/// The type of a constant that has one reader, which the text can write where it is read.
pub(crate) fn lone_constant(order: &Order<'_>, i: usize) -> Option<WgslType> {
    let (ty, _) = constant_value(order, i)?;
    let id = order.nodes[i].id.as_str();
    let mut consumers = order.doc.edges().iter().filter(|e| e.source == id);
    consumers.next()?;
    consumers.next().is_none().then_some(ty)
}

pub(crate) fn carried<'d>(
    order: &Order<'_>,
    lookup: &dyn Fn(&str) -> Option<&'d GraphDocument>,
) -> Carried {
    let mut found = Carried::default();
    let doc = order.doc;
    let constants: HashMap<&str, (usize, WgslType)> = (0..order.nodes.len())
        .filter_map(|i| Some((order.nodes[i].id.as_str(), (i, lone_constant(order, i)?))))
        .collect();
    if constants.is_empty() {
        return found;
    }
    let project = standalone(doc, lookup);
    let resolver = TypeResolver::new();
    let bindings = TypeBindings::new();
    // The builder's order is the document's own.
    let built: HashMap<&str, usize> = doc
        .nodes()
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), i))
        .collect();

    for (c, consumer) in order.nodes.iter().enumerate() {
        let edges = &order.incoming[c];
        let here: HashSet<&str> = edges
            .iter()
            .map(|e| e.source.as_str())
            .filter(|s| constants.contains_key(s))
            .collect();
        if here.is_empty() || NEVER.contains(&consumer.node_type.as_str()) {
            continue;
        }
        let output = consumer.is(GROUP_OUTPUT);
        // A compute zone's output is made when the zone opens, so the position it is written
        // at is made after it.
        let late = output || consumer.is(COMPUTE_OUTPUT);
        // Made just before the node that reads them, in its frame. A Group Output
        // is made once, so a later output's constants follow it.
        let adjacent = here.iter().all(|id| {
            let (Some(&made), Some(&read)) = (built.get(id), built.get(consumer.id.as_str()))
            else {
                return false;
            };
            let (i, _) = constants[id];
            order.nodes[i].frame == consumer.frame
                && ((late && made > read)
                    || (made < read
                        && doc.nodes()[made + 1..read]
                            .iter()
                            .all(|n| here.contains(n.id.as_str()) || n.is(GROUP_INPUT))))
        });
        let linked = edges
            .iter()
            .any(|e| !constants.contains_key(e.source.as_str()));
        if !adjacent || (FOLDED.contains(&consumer.node_type.as_str()) && !linked) {
            continue;
        }

        // Each input the node's feeds reach, in the order the node declares them.
        struct Input {
            id: String,
            family: String,
            types: Vec<WgslType>,
            forced: Option<WgslType>,
            variadic: bool,
            /// Falls back where unlinked, so it holds no value: a constant is a node.
            links_only: bool,
        }
        let inputs: Vec<Input> = if output {
            doc.outputs
                .iter()
                .filter(|h| h.ty == HandleType::Inferred)
                .filter_map(|h| {
                    let (family, types) = declared_types(&h.id, &h.ty, &[])?;
                    Some(Input {
                        id: h.id.clone(),
                        family,
                        types,
                        forced: None,
                        variadic: false,
                        links_only: false,
                    })
                })
                .collect()
        } else if let Some(definition) = consumer.definition_ref().and_then(lookup) {
            let falling_back = fallback_handle_ids(definition, &project, &mut Vec::new());
            definition
                .inputs
                .iter()
                .filter_map(|h| {
                    let (family, types) = declared_types(&h.id, &h.ty, &definition.type_variables)?;
                    Some(Input {
                        id: h.id.clone(),
                        family,
                        types,
                        forced: None,
                        variadic: false,
                        links_only: falling_back.contains(&h.id),
                    })
                })
                .collect()
        } else if is_zone_input(&consumer.node_type) {
            let paired = paired_output_id(consumer)
                .and_then(|id| order.index.get(id))
                .map(|&i| &order.nodes[i]);
            zone_items(paired)
                .iter()
                .filter_map(|item| {
                    let (family, types) = declared_types(&item.id, &item.ty, &[])?;
                    Some(Input {
                        id: item.id.clone(),
                        family,
                        types,
                        forced: None,
                        variadic: false,
                        links_only: false,
                    })
                })
                .collect()
        } else if consumer.node_type == MATCH {
            // A match's cases follow the enum linked to it, so they're read from
            // what the node holds.
            let mut cases: Vec<(i64, &str)> = edges
                .iter()
                .map(|e| e.target_handle.as_str())
                .chain(consumer.data.values.keys().map(String::as_str))
                .filter_map(|h| Some((case_value(h)?, h)))
                .collect();
            cases.sort_unstable();
            cases.dedup();
            cases
                .into_iter()
                .map(|(_, id)| Input {
                    id: id.to_owned(),
                    family: CASES_FAMILY.to_owned(),
                    types: SOCKET_TYPES.to_vec(),
                    forced: consumer.data.types.get(CASES_FAMILY).copied(),
                    variadic: false,
                    links_only: false,
                })
                .collect()
        } else {
            let descriptor = resolve_descriptor(consumer, &project);
            descriptor
                .inputs
                .iter()
                .map(|i| {
                    let family = input_family_key(i, &descriptor.inputs);
                    Input {
                        id: i.id.clone(),
                        forced: consumer.data.types.get(&family).copied(),
                        family,
                        types: i.types.clone(),
                        variadic: i.variadic,
                        links_only: i.fallback,
                    }
                })
                .collect()
        };

        // Written plain where that builds the same nodes, and with types otherwise.
        for plain in [true, false] {
            // The families holding a constant, and the kind it states.
            let kinds: HashMap<&str, ScalarKind> = edges
                .iter()
                .filter_map(|e| {
                    let (_, ty) = constants.get(e.source.as_str())?;
                    let input = inputs.iter().find(|i| i.id == e.target_handle)?;
                    (!plain && states_a_type(*ty)).then_some((input.family.as_str(), ty.kind()))
                })
                .collect();
            let suffixed = |ty: WgslType| {
                states_a_type(ty) && !(plain && ty.components() == 1 && ty != WgslType::Bool)
            };

            let mut slots: Vec<Slot<'_>> = Vec::new();
            // For each slot, the constant it would make again.
            let mut made: Vec<Option<WgslType>> = Vec::new();
            let mut stored: Vec<((usize, String), WgslType)> = Vec::new();
            // The families with a stored integer that f32 can't hold.
            let mut inexact: Vec<&str> = Vec::new();
            for input in &inputs {
                let slot = |feed| Slot {
                    family: input.family.clone(),
                    types: &input.types,
                    forced: input.forced,
                    variadic: input.variadic,
                    links_only: input.links_only,
                    feed,
                };
                let mut fed = false;
                for edge in edges.iter().filter(|e| e.target_handle == input.id) {
                    fed = true;
                    if let Some(&(_, ty)) = constants.get(edge.source.as_str()) {
                        let width = ty.components();
                        slots.push(slot(FeedType::Literal {
                            stated: suffixed(ty).then_some(ty),
                            width,
                        }));
                        made.push(Some(ty));
                        continue;
                    }
                    let origin = order.origin(edge);
                    let source = order.index[origin.source.as_str()];
                    let ty = if order.nodes[source].is(GROUP_INPUT) {
                        doc.inputs
                            .iter()
                            .find(|h| h.id == origin.source_handle)
                            .and_then(|h| h.ty.fixed())
                    } else {
                        Some(resolver.infer_handle_type(
                            &project,
                            &origin.source,
                            &origin.source_handle,
                            &bindings,
                        ))
                    };
                    slots.push(slot(FeedType::Linked(ty)));
                    made.push(None);
                }
                let Some(value) = (!fed)
                    .then(|| consumer.data.values.get(&input.id))
                    .flatten()
                else {
                    continue;
                };
                let width = stored_components(value).count();
                if stored_components(value).any(|s| {
                    let n = s.as_f64();
                    n.fract() == 0.0 && f64::from(n as f32) != n
                }) {
                    inexact.push(&input.family);
                }
                let stated = match kinds.get(input.family.as_str()) {
                    Some(&kind) if kind != ScalarKind::Bool => {
                        let ty = make_type(kind, width);
                        stored.push(((c, input.id.clone()), ty));
                        // A number with a float kind states nothing.
                        states_a_type(ty).then_some(ty)
                    }
                    _ => (width > 1).then(|| make_type(ScalarKind::F32, width)),
                };
                slots.push(slot(literal_feed(value, stated)));
                made.push(None);
            }

            // An integer f32 can't hold is an error without a type, unless what's
            // linked beside it gives one.
            let untyped = stored.is_empty()
                && inexact.iter().any(|family| {
                    !slots.iter().any(|s| {
                        s.family == *family
                            && (s.forced.is_some() || matches!(s.feed, FeedType::Linked(_)))
                    })
                });
            if plain && untyped {
                continue;
            }

            let Ok(settled) = settle(&slots) else {
                continue;
            };
            let placed = edges
                .iter()
                .filter(|e| constants.contains_key(e.source.as_str()))
                .count();
            let same = made.iter().flatten().count() == placed
                && settled
                    .iter()
                    .zip(&made)
                    .all(|(settled, made)| settled.carry == *made);
            if same {
                for id in &here {
                    let (i, ty) = constants[id];
                    let written = (suffixed(ty) || !states_a_type(ty)).then_some(ty);
                    found.constants.insert(i, written);
                }
                found.stored.extend(stored);
                break;
            }
        }
    }
    found
}
