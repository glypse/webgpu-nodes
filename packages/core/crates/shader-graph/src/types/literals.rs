//! What a literal that states a type does to the node reading it. A node's type
//! comes from what's linked to it, so a literal whose written type would be lost
//! (`5u`, `vec3f(0.3)`, `true`) has to be a node of its own where no link
//! decides. Building a group and writing it as text both ask here, so that the
//! text a printer writes builds the same nodes.

use super::node_data::{HandleType, InputValue, ScalarValue, TypeVariable};
use super::values::{ScalarKind, WgslType, highest_type, make_type};

/// What feeds one input.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FeedType {
    /// A link, with its source's type when that's known.
    Linked(Option<WgslType>),
    /// A literal: the type it states, and its width.
    Literal {
        stated: Option<WgslType>,
        width: usize,
    },
}

/// One operand of a node, with the input it feeds.
#[derive(Clone, Debug)]
pub struct Slot<'a> {
    pub family: String,
    pub types: &'a [WgslType],
    /// The family's type when it's set on the node, whatever feeds it.
    pub forced: Option<WgslType>,
    /// Takes links only, so every literal is a node.
    pub variadic: bool,
    /// Holds no value of its own (it falls back where unlinked), so every literal is a node.
    pub links_only: bool,
    pub feed: FeedType,
}

/// The family and types of a socket whose type a declaration gives: a group's
/// input or output, or a zone's item. `None` for a type variable that isn't
/// among `variables`.
pub fn declared_types(
    key: &str,
    ty: &HandleType,
    variables: &[TypeVariable],
) -> Option<(String, Vec<WgslType>)> {
    Some(match ty {
        HandleType::Fixed(ty) => (key.to_owned(), vec![*ty]),
        HandleType::Inferred => (
            key.to_owned(),
            WgslType::ALL.into_iter().filter(|t| t.is_value()).collect(),
        ),
        HandleType::Variable { variable } => (
            variable.clone(),
            variables.iter().find(|v| v.id == *variable)?.types.clone(),
        ),
    })
}

/// The components a stored value has.
pub fn stored_components(value: &InputValue) -> impl Iterator<Item = ScalarValue> + '_ {
    let width = match value {
        InputValue::Scalar(_) => 1,
        InputValue::Vector(_) => 4,
    };
    (0..width).filter_map(move |i| match value {
        InputValue::Scalar(s) => Some(*s),
        InputValue::Vector(v) => v.component(i),
    })
}

/// A literal as a feed. A bool states its type whatever wrote it; a number only
/// when `stated` says so.
pub fn literal_feed(value: &InputValue, stated: Option<WgslType>) -> FeedType {
    let bool = matches!(value, InputValue::Scalar(ScalarValue::Bool(_))).then_some(WgslType::Bool);
    FeedType::Literal {
        stated: stated.or(bool),
        width: stored_components(value).count(),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Settled {
    /// The literal is a node of this type, linked to the input.
    pub carry: Option<WgslType>,
    /// The type the input's family takes, when it's known.
    pub ty: Option<WgslType>,
}

/// Whether a literal's written type is one an unlinked input can't keep by itself.
/// A lone f32 isn't: it's what a number already is.
pub fn states_a_type(ty: WgslType) -> bool {
    ty != WgslType::F32
}

fn stated_of(slot: &Slot<'_>) -> Option<WgslType> {
    match slot.feed {
        FeedType::Literal { stated, .. } => stated,
        FeedType::Linked(_) => None,
    }
}

/// The one type literals of a family state: their kind, at the widest width.
fn joined<'a>(stated: impl Iterator<Item = WgslType> + 'a) -> Result<Option<WgslType>, String> {
    let mut found: Option<WgslType> = None;
    for ty in stated {
        let Some(so_far) = found else {
            found = Some(ty);
            continue;
        };
        let widths = (so_far.components(), ty.components());
        if so_far.kind() != ty.kind() || (widths.0 != widths.1 && widths.0 > 1 && widths.1 > 1) {
            return Err(format!("{so_far} and {ty} literals don't mix"));
        }
        if widths.1 > widths.0 {
            found = Some(ty);
        }
    }
    Ok(found)
}

/// Settles each slot of one node.
pub fn settle(slots: &[Slot<'_>]) -> Result<Vec<Settled>, String> {
    let mut settled = vec![Settled::default(); slots.len()];
    let mut done: Vec<&str> = Vec::new();
    for slot in slots {
        if done.contains(&slot.family.as_str()) {
            continue;
        }
        done.push(&slot.family);
        let members: Vec<usize> = (0..slots.len())
            .filter(|&i| slots[i].family == slot.family)
            .collect();
        settle_family(slots, &members, &mut settled)?;
    }
    Ok(settled)
}

fn settle_family(
    slots: &[Slot<'_>],
    members: &[usize],
    settled: &mut [Settled],
) -> Result<(), String> {
    let first = &slots[members[0]];
    let literals: Vec<usize> = members
        .iter()
        .copied()
        .filter(|&i| matches!(slots[i].feed, FeedType::Literal { .. }))
        .collect();
    if literals.is_empty() {
        return Ok(());
    }
    let linked: Vec<Option<WgslType>> = members
        .iter()
        .filter_map(|&i| match slots[i].feed {
            FeedType::Linked(ty) => Some(ty),
            FeedType::Literal { .. } => None,
        })
        .collect();
    let stated = || joined(literals.iter().filter_map(|&i| stated_of(&slots[i])));

    if first.variadic {
        let kind = match first.forced.or_else(|| linked.iter().find_map(|t| *t)) {
            Some(ty) => ty.kind(),
            None => stated()?.map_or(ScalarKind::F32, WgslType::kind),
        };
        for &i in &literals {
            let FeedType::Literal { stated, width } = slots[i].feed else {
                continue;
            };
            let ty = make_type(kind, width.max(stated.map_or(1, WgslType::components)));
            settled[i] = Settled {
                carry: Some(ty),
                ty: Some(ty),
            };
        }
        return Ok(());
    }

    let allowed = first.types;
    let decided = first.forced.or(match allowed {
        [only] => Some(*only),
        _ => None,
    });
    let mut carried: Option<(usize, WgslType)> = None;
    let ty = if let Some(ty) = decided {
        Some(ty)
    } else if linked.iter().any(Option::is_none) {
        None
    } else {
        let linked: Vec<WgslType> = linked.into_iter().flatten().collect();
        let fallback = highest_type(&linked, allowed);
        // What the literals would make the family, if it takes it.
        let wanted = if linked.is_empty() {
            stated()?.filter(|t| states_a_type(*t))
        } else {
            let width = literals
                .iter()
                .filter_map(|&i| stated_of(&slots[i]))
                .map(WgslType::components)
                .max()
                .unwrap_or(1);
            (width > fallback.components()).then(|| make_type(fallback.kind(), width))
        };
        match wanted {
            Some(wanted)
                if wanted != fallback
                    && highest_type(
                        &linked.iter().copied().chain([wanted]).collect::<Vec<_>>(),
                        allowed,
                    ) == wanted =>
            {
                carried = literals
                    .iter()
                    .copied()
                    .find(|&i| {
                        stated_of(&slots[i]).is_some_and(|s| {
                            s.components() == wanted.components()
                                && (!linked.is_empty() || s == wanted)
                        })
                    })
                    .map(|i| (i, wanted));
                Some(wanted)
            }
            _ => Some(fallback),
        }
    };
    for &i in &literals {
        settled[i].ty = ty;
    }
    if let Some((i, carry)) = carried {
        settled[i].carry = Some(carry);
    }
    for &i in &literals {
        let FeedType::Literal { stated, width } = slots[i].feed else {
            continue;
        };
        if slots[i].links_only && settled[i].carry.is_none() {
            settled[i].carry = Some(ty.unwrap_or_else(|| {
                make_type(
                    stated.map_or(ScalarKind::F32, WgslType::kind),
                    width.max(stated.map_or(1, WgslType::components)),
                )
            }));
        }
    }
    Ok(())
}
