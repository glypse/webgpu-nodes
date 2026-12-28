//! What a Curve, Color Ramp, Image, Video or Audio In node holds besides its
//! inputs: a curve's points, a ramp's stops, an asset and a video's playback.
//! They are the arguments `points`, `stops`, `asset`, `start`, `speed` and
//! `end`, and an asset's name as the first argument.

use group_builder::Operand;
use shader_graph::assets::{Asset, AssetKind, DEFAULT_PLAYBACK, VideoEnd, VideoPlayback};
use shader_graph::curve::{CurvePoint, CurvePointKind, Vec2, smooth_handles};
use shader_graph::nodes::block::AUDIO_IN;
use shader_graph::nodes::{IMAGE, VIDEO};
use shader_graph::ramp::{RampStop, is_ramp_stop_id};
use shader_graph::types::NodeDescriptor;

use super::literal::fold;
use super::{Lowerer, names};
use crate::ast::{Arg, Expr, ExprKind, Pos};
use crate::error::Code;

/// The calls that are the items of a `points` or `stops` list, and mean nothing elsewhere.
pub(crate) fn is_list_item(name: &str) -> bool {
    matches!(name, "point" | "stop")
}

const KINDS: [(&str, CurvePointKind); 4] = [
    ("vector", CurvePointKind::Vector),
    ("free", CurvePointKind::Free),
    ("aligned", CurvePointKind::Aligned),
    ("mirrored", CurvePointKind::Mirrored),
];

const ENDS: [(&str, VideoEnd); 3] = [
    ("loop", VideoEnd::Loop),
    ("hold", VideoEnd::Hold),
    ("transparent", VideoEnd::Transparent),
];

/// What a node call holds, as the builder takes it.
#[derive(Default)]
pub(super) struct HeldSpec {
    pub curve: Option<Vec<CurvePoint>>,
    pub ramp: Option<Vec<RampStop>>,
    pub asset: Option<String>,
    pub playback: Option<VideoPlayback>,
}

/// The arguments of a node call that set what it holds, taken out of the others.
#[derive(Default)]
pub(super) struct HeldArgs {
    /// The asset: its name as the first argument, or its id as `asset =`.
    asset: Option<(Arg, bool)>,
    start: Option<Arg>,
    speed: Option<Arg>,
    end: Option<Arg>,
    points: Option<Arg>,
    stops: Option<Arg>,
}

/// A ramp's stops, and the operand of each stop's colour input by its id.
type RampStops = (Vec<RampStop>, Vec<(String, Operand)>);

impl HeldArgs {
    pub(super) fn is_empty(&self) -> bool {
        self.asset.is_none()
            && self.start.is_none()
            && self.speed.is_none()
            && self.end.is_none()
            && self.points.is_none()
            && self.stops.is_none()
    }
}

/// The kind of asset a media node reads.
fn kind_of(node_type: &str) -> Option<AssetKind> {
    match node_type {
        IMAGE => Some(AssetKind::Image),
        VIDEO => Some(AssetKind::Video),
        AUDIO_IN => Some(AssetKind::Audio),
        _ => None,
    }
}

fn kind_name(kind: AssetKind) -> &'static str {
    match kind {
        AssetKind::Image => "image",
        AssetKind::Video => "video",
        AssetKind::Audio => "audio file",
        AssetKind::Recording => "recording",
    }
}

fn number_of(e: &Expr) -> Option<f64> {
    fold(e)
        .and_then(|lit| lit.as_f64())
        .filter(|n| n.is_finite())
}

impl Lowerer<'_> {
    /// Takes the arguments that set what the node holds out of `args`; the rest are
    /// its inputs and settings.
    pub(super) fn split_held(
        &mut self,
        desc: &NodeDescriptor,
        args: &[Arg],
    ) -> (Vec<Arg>, HeldArgs) {
        let media = kind_of(&desc.type_id).is_some();
        let mut held = HeldArgs::default();
        let mut rest = Vec::new();
        for (index, arg) in args.iter().enumerate() {
            let name = arg.name.as_ref().map(|n| n.text.as_str());
            let taken = match (name, &arg.value.kind) {
                (None, ExprKind::Str(_)) if media && index == 0 => {
                    held.asset = Some((arg.clone(), false));
                    true
                }
                (None, ExprKind::Str(_)) if media => {
                    self.error(
                        arg.value.pos,
                        Code::Type,
                        "the asset's name is the first argument, and a node reads one asset",
                    );
                    true
                }
                (Some("asset"), _) if media => {
                    if held.asset.is_some() {
                        self.error(
                            arg.value.pos,
                            Code::Type,
                            "the asset is given twice: by name as the first argument, and as `asset =`",
                        );
                    }
                    held.asset = Some((arg.clone(), true));
                    true
                }
                (Some(field @ ("start" | "speed" | "end")), _) if desc.type_id == VIDEO => {
                    let slot = match field {
                        "start" => &mut held.start,
                        "speed" => &mut held.speed,
                        _ => &mut held.end,
                    };
                    *slot = Some(arg.clone());
                    true
                }
                (Some("points"), _) if desc.type_id == "curve" => {
                    held.points = Some(arg.clone());
                    true
                }
                (Some("stops"), _) if desc.type_id == "color-ramp" => {
                    held.stops = Some(arg.clone());
                    true
                }
                _ => false,
            };
            if !taken {
                rest.push(arg.clone());
            }
        }
        (rest, held)
    }

    /// What the held arguments set, with the operands of a ramp's stops, which are
    /// inputs of the node: `(input id, operand)`.
    pub(super) fn held_spec(
        &mut self,
        desc: &NodeDescriptor,
        held: &HeldArgs,
    ) -> Option<(HeldSpec, Vec<(String, Operand)>)> {
        let mut spec = HeldSpec::default();
        let mut stops = Vec::new();
        let mut ok = true;
        if let Some(arg) = &held.points {
            match self.curve_points(arg) {
                Some(points) => spec.curve = Some(points),
                None => ok = false,
            }
        }
        if let Some(arg) = &held.stops {
            match self.ramp_stops(arg) {
                Some((ramp, operands)) => {
                    spec.ramp = Some(ramp);
                    stops = operands;
                }
                None => ok = false,
            }
        }
        if let Some((arg, by_id)) = &held.asset {
            match self.asset_id(desc, arg, *by_id) {
                Some(id) => spec.asset = Some(id),
                None => ok = false,
            }
        }
        if held.start.is_some() || held.speed.is_some() || held.end.is_some() {
            match self.playback(held) {
                Some(playback) => spec.playback = Some(playback).filter(|p| *p != DEFAULT_PLAYBACK),
                None => ok = false,
            }
        }
        ok.then_some((spec, stops))
    }

    fn list_items<'e>(&mut self, arg: &'e Arg, what: &str, example: &str) -> Option<&'e [Expr]> {
        match &arg.value.kind {
            ExprKind::List(items) => Some(items),
            _ => {
                self.error(
                    arg.value.pos,
                    Code::Type,
                    format!("{what} takes a list; write `{example}`"),
                );
                None
            }
        }
    }

    /// The call `item` is, when it is `name(…)`: its arguments.
    fn list_item<'e>(&mut self, item: &'e Expr, name: &str, in_what: &str) -> Option<&'e [Arg]> {
        match &item.kind {
            ExprKind::Call {
                callee,
                type_args,
                args,
            } if callee.text == name && type_args.is_empty() => Some(args),
            _ => {
                self.error(
                    item.pos,
                    Code::Type,
                    format!("{in_what} are {name}(…) items, such as `{name}(0.5, 0.5)`"),
                );
                None
            }
        }
    }

    fn curve_points(&mut self, arg: &Arg) -> Option<Vec<CurvePoint>> {
        let items = self.list_items(
            arg,
            "a curve's points",
            "points = [point(0, 0), point(1, 1)]",
        )?;
        struct Written {
            x: f64,
            y: f64,
            kind: CurvePointKind,
            left: Option<Vec2>,
            right: Option<Vec2>,
        }
        let mut written = Vec::new();
        let mut ok = true;
        for item in items {
            let Some(args) = self.list_item(item, "point", "a curve's points") else {
                ok = false;
                continue;
            };
            match self.point(item.pos, args) {
                Some(point) => written.push(Written {
                    x: point.0,
                    y: point.1,
                    kind: point.2,
                    left: point.3,
                    right: point.4,
                }),
                None => ok = false,
            }
        }
        if !ok {
            return None;
        }
        if written.len() < 2 {
            self.error(
                arg.value.pos,
                Code::Type,
                format!(
                    "a curve needs at least two points, given {}; write `points = [point(0, 0), point(1, 1)]`",
                    written.len()
                ),
            );
            return None;
        }
        if written.windows(2).any(|pair| pair[1].x < pair[0].x) {
            self.note(
                arg.value.pos,
                "the points aren't in order of x; the curve keeps them sorted, as the editor does",
            );
            written.sort_by(|a, b| a.x.total_cmp(&b.x));
        }
        // The handles a point isn't given are those a new point gets: smooth ones.
        let bare: Vec<CurvePoint> = written
            .iter()
            .map(|w| CurvePoint {
                x: w.x,
                y: w.y,
                kind: w.kind,
                left: Vec2::default(),
                right: Vec2::default(),
            })
            .collect();
        Some(
            written
                .iter()
                .enumerate()
                .map(|(i, w)| {
                    let (left, right) = smooth_handles(&bare, i);
                    CurvePoint {
                        left: w.left.unwrap_or(left),
                        right: w.right.unwrap_or(right),
                        ..bare[i]
                    }
                })
                .collect(),
        )
    }

    /// `point(x, y, kind, left = vec2f(…), right = vec2f(…))`: its place, kind and handles.
    #[allow(clippy::type_complexity)]
    fn point(
        &mut self,
        pos: Pos,
        args: &[Arg],
    ) -> Option<(f64, f64, CurvePointKind, Option<Vec2>, Option<Vec2>)> {
        let mut positional = args.iter().filter(|a| a.name.is_none());
        let (Some(x), Some(y)) = (positional.next(), positional.next()) else {
            self.error(
                pos,
                Code::Type,
                "a point takes its x and y: `point(0.5, 0.8)`, then a kind and handles if it has them",
            );
            return None;
        };
        let kind_arg = positional.next();
        if let Some(extra) = positional.next() {
            self.error(
                extra.value.pos,
                Code::Type,
                "a point takes x, y and a kind; handles are named: `left = vec2f(-0.2, 0)`",
            );
            return None;
        }
        let mut ok = true;
        let mut coordinate = |this: &mut Self, arg: &Arg, name: &str| -> f64 {
            match number_of(&arg.value) {
                Some(n) if (0.0..=1.0).contains(&n) => n,
                Some(n) => {
                    this.error(
                        arg.value.pos,
                        Code::Type,
                        format!("a point's {name} is {n}, outside 0 to 1; the curve lives in the unit square"),
                    );
                    ok = false;
                    0.0
                }
                None => {
                    this.error(
                        arg.value.pos,
                        Code::Type,
                        format!("a point's {name} is a number"),
                    );
                    ok = false;
                    0.0
                }
            }
        };
        let (px, py) = (coordinate(self, x, "x"), coordinate(self, y, "y"));
        let kind = match kind_arg {
            None => CurvePointKind::Aligned,
            Some(arg) => match &arg.value.kind {
                ExprKind::Name(name) => match KINDS.iter().find(|(n, _)| n == name) {
                    Some((_, kind)) => *kind,
                    None => {
                        self.unknown_choice(arg.value.pos, name, "a kind", &KINDS.map(|(n, _)| n));
                        ok = false;
                        CurvePointKind::Aligned
                    }
                },
                _ => {
                    self.error(
                        arg.value.pos,
                        Code::Type,
                        "a point's kind is a name: vector, free, aligned or mirrored",
                    );
                    ok = false;
                    CurvePointKind::Aligned
                }
            },
        };
        let (mut left, mut right) = (None, None);
        for arg in args.iter().filter(|a| a.name.is_some()) {
            let Some(name) = &arg.name else { continue };
            let slot = match name.text.as_str() {
                "left" => &mut left,
                "right" => &mut right,
                other => {
                    self.unknown_choice(
                        name.pos,
                        other,
                        "an argument of a point",
                        &["left", "right"],
                    );
                    ok = false;
                    continue;
                }
            };
            match self.handle(&arg.value, &name.text) {
                Some(handle) => *slot = Some(handle),
                None => ok = false,
            }
        }
        ok.then_some((px, py, kind, left, right))
    }

    /// A handle's offset from its point: `vec2f(x, y)`. The left one points left and the right one right.
    fn handle(&mut self, e: &Expr, side: &str) -> Option<Vec2> {
        let parts = match &e.kind {
            ExprKind::Call { callee, args, .. }
                if callee.text == "vec2f"
                    && args.len() == 2
                    && args.iter().all(|a| a.name.is_none()) =>
            {
                args.iter()
                    .map(|a| number_of(&a.value))
                    .collect::<Option<Vec<f64>>>()
            }
            _ => None,
        };
        let Some([x, y]) = parts
            .as_deref()
            .and_then(|p| <&[f64; 2]>::try_from(p).ok())
            .copied()
        else {
            self.error(
                e.pos,
                Code::Type,
                format!("a point's {side} handle is a vec2f of numbers, its offset from the point: `{side} = vec2f(0.2, 0)`"),
            );
            return None;
        };
        let wrong = if side == "left" { x > 0.0 } else { x < 0.0 };
        if wrong {
            self.error(
                e.pos,
                Code::Type,
                format!(
                    "the {side} handle points {side}, so its x is {} 0; it is {x}",
                    if side == "left" {
                        "at most"
                    } else {
                        "at least"
                    }
                ),
            );
            return None;
        }
        Some(Vec2::new(x, y))
    }

    /// A ramp's stops, sorted by position as the editor keeps them, with each stop's
    /// colour as the operand of the input named by its id.
    fn ramp_stops(&mut self, arg: &Arg) -> Option<RampStops> {
        let items = self.list_items(
            arg,
            "a color ramp's stops",
            "stops = [stop(0, vec4f(0, 0, 0, 1)), stop(1, vec4f(1, 1, 1, 1))]",
        )?;
        let mut written: Vec<(f64, Operand)> = Vec::new();
        let mut ok = true;
        for item in items {
            let Some(args) = self.list_item(item, "stop", "a color ramp's stops") else {
                ok = false;
                continue;
            };
            let [position, colour] = args else {
                self.error(
                    item.pos,
                    Code::Type,
                    format!(
                        "a stop takes a position and a colour, given {}: `stop(0.4, vec4f(1, 0, 0, 1))`",
                        args.len()
                    ),
                );
                ok = false;
                continue;
            };
            if let Some(named) = [position, colour].into_iter().find(|a| a.name.is_some()) {
                let at = named.name.as_ref().map_or(item.pos, |n| n.pos);
                self.error(
                    at,
                    Code::Syntax,
                    "a stop takes its position and colour in order: `stop(0.4, colour)`",
                );
                ok = false;
                continue;
            }
            let at = match number_of(&position.value) {
                Some(n) if (0.0..=1.0).contains(&n) => Some(n),
                Some(n) => {
                    self.error(
                        position.value.pos,
                        Code::Type,
                        format!(
                            "a stop's position is {n}, outside 0 to 1; a ramp runs from 0 to 1"
                        ),
                    );
                    None
                }
                None => {
                    self.error(
                        position.value.pos,
                        Code::Type,
                        "a stop's position is a number from 0 to 1",
                    );
                    None
                }
            };
            let operand = self.operand_of_expr(&colour.value);
            match (at, operand) {
                (Some(at), Some(operand)) => written.push((at, operand)),
                _ => ok = false,
            }
        }
        if !ok {
            return None;
        }
        if written.is_empty() {
            self.error(
                arg.value.pos,
                Code::Type,
                "a color ramp needs at least one stop; write `stops = [stop(0, vec4f(0, 0, 0, 1)), stop(1, vec4f(1, 1, 1, 1))]`",
            );
            return None;
        }
        if written.windows(2).any(|pair| pair[1].0 < pair[0].0) {
            self.note(
                arg.value.pos,
                "the stops aren't in order of position; the ramp keeps them sorted, as the editor does",
            );
            written.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        let stops: Vec<RampStop> = written
            .iter()
            .enumerate()
            .map(|(n, (position, _))| RampStop {
                id: format!("stop-{n}"),
                position: *position,
            })
            .collect();
        debug_assert!(stops.iter().all(|s| is_ramp_stop_id(&s.id)));
        let operands = stops
            .iter()
            .zip(written)
            .map(|(stop, (_, operand))| (stop.id.clone(), operand))
            .collect();
        Some((stops, operands))
    }

    /// The id of the asset an argument names: by its name, or by its id after `asset =`.
    fn asset_id(&mut self, desc: &NodeDescriptor, arg: &Arg, by_id: bool) -> Option<String> {
        let kind = kind_of(&desc.type_id)?;
        let node = names::snake(&desc.type_id);
        let ExprKind::Str(text) = &arg.value.kind else {
            self.error(
                arg.value.pos,
                Code::Type,
                format!("a {node}'s asset is a string: `{node}(\"name\")`"),
            );
            return None;
        };
        let of_kind: Vec<&Asset> = self.assets.iter().filter(|a| a.kind() == kind).collect();
        if by_id {
            // An id the project doesn't have is kept, as a file with a missing asset is.
            return match self.assets.iter().find(|a| a.id() == text) {
                Some(asset) if asset.kind() != kind => {
                    self.error(
                        arg.value.pos,
                        Code::Type,
                        format!(
                            "asset \"{text}\" is {} {}, not {} {}",
                            article(asset.kind()),
                            kind_name(asset.kind()),
                            article(kind),
                            kind_name(kind),
                        ),
                    );
                    None
                }
                _ => Some(text.clone()),
            };
        }
        let matching: Vec<&&Asset> = of_kind.iter().filter(|a| a.name() == text).collect();
        match matching.as_slice() {
            [one] => Some(one.id().to_owned()),
            [] => {
                let choices: Vec<String> = of_kind.iter().map(|a| a.name().to_owned()).collect();
                let what = format!("no {} named \"{text}\"", kind_name(kind));
                if choices.is_empty() {
                    self.fail(
                        arg.value.pos,
                        Code::UnknownName,
                        what,
                        format!("the project has no {}s", kind_name(kind)),
                    );
                } else {
                    let hint = names::hint(
                        text,
                        &choices,
                        &format!("the project's {}s", kind_name(kind)),
                    );
                    let hint = if choices.len() > 8 && hint.is_empty() {
                        format!("the project has {} {}s", choices.len(), kind_name(kind))
                    } else {
                        hint
                    };
                    self.fail(arg.value.pos, Code::UnknownName, what, hint);
                }
                None
            }
            several => {
                let ids: Vec<String> = several.iter().map(|a| format!("\"{}\"", a.id())).collect();
                self.error(
                    arg.value.pos,
                    Code::Type,
                    format!(
                        "{} {}s are named \"{text}\"; pick one by id: `{node}(asset = {})` (ids: {})",
                        several.len(),
                        kind_name(kind),
                        ids[0],
                        ids.join(", ")
                    ),
                );
                None
            }
        }
    }

    /// A video's playback from the arguments given: the others are the defaults.
    fn playback(&mut self, held: &HeldArgs) -> Option<VideoPlayback> {
        let mut playback = DEFAULT_PLAYBACK;
        let mut ok = true;
        for (arg, field) in [(&held.start, "start"), (&held.speed, "speed")] {
            let Some(arg) = arg else { continue };
            match number_of(&arg.value) {
                Some(n) if field == "start" => playback.start = n,
                Some(n) => playback.speed = n,
                None => {
                    self.error(
                        arg.value.pos,
                        Code::Type,
                        format!("a video's {field} is a number"),
                    );
                    ok = false;
                }
            }
        }
        if let Some(arg) = &held.end {
            let given = match &arg.value.kind {
                ExprKind::Name(name) | ExprKind::Str(name) => Some(name.as_str()),
                _ => None,
            };
            match given.and_then(|g| ENDS.iter().find(|(n, _)| *n == g)) {
                Some((_, end)) => playback.end = *end,
                None => {
                    self.unknown_choice(
                        arg.value.pos,
                        given.unwrap_or_default(),
                        "an end",
                        &ENDS.map(|(n, _)| n),
                    );
                    ok = false;
                }
            }
        }
        ok.then_some(playback)
    }

    fn unknown_choice(&mut self, pos: Pos, given: &str, what: &str, choices: &[&str]) {
        let choices: Vec<String> = choices.iter().map(|c| (*c).to_owned()).collect();
        let hint = names::hint(given, &choices, "options");
        self.fail(
            pos,
            Code::UnknownOption,
            format!("\"{given}\" isn't {what}"),
            hint,
        );
    }
}

fn article(kind: AssetKind) -> &'static str {
    match kind {
        AssetKind::Image | AssetKind::Audio => "an",
        AssetKind::Video | AssetKind::Recording => "a",
    }
}
