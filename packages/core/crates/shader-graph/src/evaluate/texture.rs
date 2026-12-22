//! What the CPU evaluator keeps of a texture, and the arithmetic of its texels.

use rustc_hash::FxHashMap;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::nodes::cpu::coerce;
use crate::passes::{LoopRef, RenderDraw, Size, SocketRef, TextureFormat, texel_type};
use crate::types::{ScalarKind, Value, WgslType};

/// A texture the evaluator reads: its texels are computed when they're read, and kept.
pub struct CpuTexture {
    /// Unique within one evaluator, so caches can key on it.
    pub id: usize,
    pub size: Size,
    /// How many mip levels it has.
    pub levels: u32,
    pub format: TextureFormat,
    pub texels: Texels,
    pub cache: RefCell<TexelCache>,
}

/// Channels per texel. Every texel the evaluator computes is RGBA: `fit_format`
/// pads each one to four.
pub const LANES: usize = 4;

/// Computed texels in 32x32 tiles, each allocated when one of its texels is
/// first stored: reads are dense within a tile, and a large texture of which
/// only a few texels are read stays small.
pub struct TexelCache {
    tiles_across: usize,
    tiles: Vec<Option<Box<Tile>>>,
}

const TILE: usize = 32;

struct Tile {
    values: [[f64; LANES]; TILE * TILE],
    /// Any f64 can be a texel, so which ones are stored is kept apart.
    filled: [u64; TILE * TILE / 64],
}

impl TexelCache {
    pub fn new(size: Size) -> Self {
        let tiles_across = (size.width as usize).div_ceil(TILE);
        let tiles_down = (size.height as usize).div_ceil(TILE);
        Self {
            tiles_across,
            tiles: std::iter::repeat_with(|| None)
                .take(tiles_across * tiles_down)
                .collect(),
        }
    }

    fn locate(&self, x: u32, y: u32) -> (usize, usize) {
        let (x, y) = (x as usize, y as usize);
        (
            (y / TILE) * self.tiles_across + x / TILE,
            (y % TILE) * TILE + x % TILE,
        )
    }

    pub fn get(&self, x: u32, y: u32) -> Option<[f64; LANES]> {
        let (tile, i) = self.locate(x, y);
        let tile = self.tiles[tile].as_deref()?;
        ((tile.filled[i / 64] >> (i % 64)) & 1 == 1).then(|| tile.values[i])
    }

    pub fn set(&mut self, x: u32, y: u32, value: [f64; LANES]) {
        let (tile, i) = self.locate(x, y);
        let tile = self.tiles[tile].get_or_insert_with(|| {
            Box::new(Tile {
                values: [[0.0; LANES]; TILE * TILE],
                filled: [0; TILE * TILE / 64],
            })
        });
        tile.values[i] = value;
        tile.filled[i / 64] |= 1 << (i % 64);
    }
}

/// How a texture's texels are computed.
pub enum Texels {
    /// Transparent black.
    Empty,
    /// A value rendered over the texture, at the texel's pixel of the frame it's drawn in.
    Render {
        target: SocketRef,
        draw: Option<RenderDraw>,
        /// The resolution a texel's frame is computed at, unless drawn: then the texture's size.
        resolution: [f64; 2],
        scope: Rc<Scope>,
    },
    /// An item of a Repeat Passes zone as an iteration or its end leaves it.
    LoopItem {
        path: Vec<String>,
        /// The node whose input gives the item: the zone's input, or its output.
        node: String,
        item: String,
        ty: WgslType,
        scope: Rc<Scope>,
    },
    /// A mip level: each texel a box filter of the level before it.
    Mip { parent: Rc<CpuTexture> },
    /// An item of a compute zone: the value its output's item holds at each
    /// texel, computed by the invocation that writes the texel.
    Compute(Box<ComputeTexels>),
}

/// What a texel of a compute zone's item is computed from.
pub struct ComputeTexels {
    pub path: Vec<String>,
    /// The compute output node, and the item's input on it.
    pub node: String,
    pub item: String,
    pub ty: WgslType,
    pub format: TextureFormat,
    /// The size the zone dispatches over: its first item's.
    pub domain: [f64; 2],
    pub workgroup: [u32; 2],
    pub texels_per_workgroup: [u32; 2],
    pub scope: Rc<Scope>,
}

/// The items of a Repeat Passes zone, by the id of the pair keeping each.
#[derive(Default)]
pub struct LoopItems {
    pub textures: FxHashMap<String, Rc<CpuTexture>>,
    pub buffers: FxHashMap<String, Rc<Vec<Vec<f64>>>>,
}

/// What a loop is at: its iteration, and the items it holds at that iteration.
#[derive(Clone)]
pub struct LoopScope {
    pub iteration: usize,
    pub items: Rc<LoopItems>,
}

/// The loops being run around what's computed, by loop id. A texture keeps the
/// scope it was made in: its texels are computed in that scope, whenever they're read.
pub type Scope = BTreeMap<String, LoopScope>;

/// Names a scope, so textures made in different runs of the same loop don't share a cache entry.
pub fn scope_key(scope: &Scope) -> String {
    scope
        .iter()
        .map(|(id, l)| format!("{id}={}", l.iteration))
        .collect::<Vec<_>>()
        .join(",")
}

/// The loop's read of a scope with `loop_ref`'s loop at `iteration`, holding `items`.
pub fn with_loop(
    outer: &Scope,
    loop_ref: &LoopRef,
    iteration: usize,
    items: Rc<LoopItems>,
) -> Rc<Scope> {
    let mut scope = outer.clone();
    scope.insert(loop_ref.id(), LoopScope { iteration, items });
    Rc::new(scope)
}

/// A value as a canvas shows it: vec4 as it is, vec3 opaque, narrower values
/// widened as codegen widens them (a scalar splatted, a vec2 zero-filled).
pub fn canvas_colour(value: &[f64]) -> [f64; 4] {
    let at = |i: usize| value.get(i).copied().unwrap_or(0.0);
    match value.len() {
        0 | 1 => [at(0), at(0), at(0), 1.0],
        2 => [at(0), at(1), 0.0, 1.0],
        3 => [at(0), at(1), at(2), 1.0],
        _ => [at(0), at(1), at(2), at(3)],
    }
}

/// A value of `ty` as the colour a render of it is: how `canvas_colour` widens it, typed first.
pub fn field_color(value: &[f64], ty: WgslType) -> Value {
    let at = |i: usize| value.get(i).copied().unwrap_or(0.0);
    match ty.components() {
        1 => vec![at(0), at(0), at(0), 1.0],
        2 => vec![at(0), at(1), 0.0, 1.0],
        3 => vec![at(0), at(1), at(2), 1.0],
        _ => vec![at(0), at(1), at(2), at(3)],
    }
}

/// A value of `ty` as the texel `format` keeps: floats are colours, integers keep their values.
pub fn pack_texel(value: &[f64], ty: WgslType, format: TextureFormat) -> Value {
    let texel = if format.scalar() == ScalarKind::F32 {
        field_color(&coerce(value, ty), ty)
    } else {
        coerce(&coerce(value, ty), texel_type(format))
    };
    fit_format(&texel, format)
}

/// A value of `ty` as the texel of `format` it's stored in.
pub fn store_texel(value: &[f64], ty: WgslType, format: TextureFormat) -> Value {
    fit_format(&coerce(&coerce(value, ty), texel_type(format)), format)
}

/// A texel with the channels `format` has; the rest are zero, alpha one. Unorm
/// channels are rounded to their 8-bit steps.
fn fit_format(texel: &[f64], format: TextureFormat) -> Value {
    let channels = format.channels();
    (0..4)
        .map(|i| {
            let c = texel.get(i).copied().unwrap_or(0.0);
            if i >= channels {
                if i == 3 { 1.0 } else { 0.0 }
            } else if format == TextureFormat::Rgba8Unorm {
                (c.clamp(0.0, 1.0) * 255.0).round() / 255.0
            } else {
                c
            }
        })
        .collect()
}

/// The index of texel `index` of an axis of `n` texels, for an extension mode:
/// wrapped for repeat, mirrored for mirror, else clamped to the edge.
pub fn address(index: i64, n: u32, extension: i64) -> u32 {
    let n = i64::from(n);
    let wrapped = match extension {
        REPEAT => index.rem_euclid(n),
        MIRROR => {
            let period = index.rem_euclid(2 * n);
            if period < n {
                period
            } else {
                2 * n - 1 - period
            }
        }
        _ => index.clamp(0, n - 1),
    };
    wrapped as u32
}

pub const REPEAT: i64 = 1;
pub const MIRROR: i64 = 2;
pub const TRANSPARENT: i64 = 3;

/// The interpolation of `Sample Texture`'s linear mode.
pub const LINEAR: i64 = 0;

pub fn mix(a: &[f64], b: &[f64], t: f64) -> Value {
    a.iter()
        .enumerate()
        .map(|(i, c)| c * (1.0 - t) + b.get(i).copied().unwrap_or(0.0) * t)
        .collect()
}
