//! Values of up to four components, and how a value of one type becomes another.

/// Components of the widest value.
pub const LANES: usize = 4;

pub type Value = Vec<f64>;

/// The scalar kind of a value's components.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Scalar {
    Bool,
    U32,
    I32,
    F32,
}

/// A value's type: its scalar kind and component count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Ty {
    pub kind: Scalar,
    pub width: u8,
}

impl Ty {
    pub const F32: Ty = Ty::new(Scalar::F32, 1);

    pub const fn new(kind: Scalar, width: u8) -> Self {
        Self { kind, width }
    }

    pub const fn components(self) -> usize {
        self.width as usize
    }
}

/// A value of up to four components, held without allocating.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Lanes {
    pub v: [f64; LANES],
    pub n: usize,
}

impl Lanes {
    /// A value no source has: its length is more than a source's can be.
    pub(crate) fn unseen() -> Self {
        Self {
            v: [f64::NAN; LANES],
            n: usize::MAX,
        }
    }

    /// Whether the two values hold the same bits, so a NaN is the same as itself.
    pub fn same_bits(&self, other: &Self) -> bool {
        self.n == other.n
            && self
                .v
                .iter()
                .zip(&other.v)
                .all(|(a, b)| a.to_bits() == b.to_bits())
    }

    /// A value's components; those past the fourth are dropped.
    pub fn of(value: &[f64]) -> Self {
        let mut lanes = Self {
            v: [0.0; LANES],
            n: value.len().min(LANES),
        };
        lanes.v[..lanes.n].copy_from_slice(&value[..lanes.n]);
        lanes
    }

    pub fn scalar(x: f64) -> Self {
        Self {
            v: [x, 0.0, 0.0, 0.0],
            n: 1,
        }
    }

    pub fn as_slice(&self) -> &[f64] {
        &self.v[..self.n]
    }

    pub fn to_vec(self) -> Value {
        self.as_slice().to_vec()
    }

    /// Component `i` as values are widened: a single component stands for
    /// all of them, and missing ones are zero.
    #[inline]
    pub fn lane(&self, i: usize) -> f64 {
        if self.n == 1 {
            self.v[0]
        } else if i < self.n {
            self.v[i]
        } else {
            0.0
        }
    }

    /// The value's first `width` components, widened as [`Lanes::lane`] does.
    pub fn fit(&self, width: usize) -> Self {
        let mut out = Self {
            v: [0.0; LANES],
            n: width.min(LANES),
        };
        for i in 0..out.n {
            out.v[i] = self.lane(i);
        }
        out
    }

    /// As [`coerce`].
    #[inline]
    pub fn coerce(&self, ty: Ty) -> Self {
        let mut out = Self {
            v: [0.0; LANES],
            n: ty.components().min(LANES),
        };
        for i in 0..out.n {
            out.v[i] = as_kind(ty.kind, self.lane(i));
        }
        out
    }

    /// As [`convert`].
    #[inline]
    pub fn convert(&self, from: Ty, to: Ty) -> Self {
        let mut out = Self {
            v: [0.0; LANES],
            n: to.components().min(LANES),
        };
        for i in 0..out.n {
            out.v[i] = convert_scalar(to.kind, from.kind, self.lane(i));
        }
        out
    }

    pub(crate) fn map(&self, f: impl Fn(f64) -> f64) -> Self {
        let mut out = *self;
        for c in &mut out.v[..out.n] {
            *c = f(*c);
        }
        out
    }
}

/// Component `i` of a value, a single component standing for all of them.
pub fn lane_of(value: &[f64], i: usize) -> f64 {
    if value.len() == 1 {
        value[0]
    } else {
        value.get(i).copied().unwrap_or(0.0)
    }
}

/// Component-wise `f`, a single component standing for all of them.
pub fn zip(values: &[Value], f: impl Fn(&[f64]) -> f64) -> Value {
    let width = values.iter().map(Vec::len).max().unwrap_or(0);
    let count = values.len().min(LANES);
    (0..width)
        .map(|i| {
            let mut args = [0.0; LANES];
            for (slot, v) in args.iter_mut().zip(values) {
                *slot = lane_of(v, i);
            }
            f(&args[..count])
        })
        .collect()
}

/// [`zip`] of values held as lanes.
#[inline]
pub fn zip_lanes(values: &[Lanes], f: impl Fn(&[f64]) -> f64) -> Lanes {
    let width = values.iter().map(|v| v.n).max().unwrap_or(0);
    let count = values.len().min(LANES);
    let mut out = Lanes {
        v: [0.0; LANES],
        n: width,
    };
    for (i, lane) in out.v.iter_mut().enumerate().take(width) {
        let mut args = [0.0; LANES];
        for (slot, v) in args.iter_mut().zip(values) {
            *slot = v.lane(i);
        }
        *lane = f(&args[..count]);
    }
    out
}

/// A value with `width` components, a single one standing for all of them.
pub fn fit(value: &[f64], width: usize) -> Value {
    (0..width).map(|i| lane_of(value, i)).collect()
}

/// An integer result of kind `kind`, wrapped to its 32 bits.
pub(crate) fn wrap_int(kind: Scalar, n: i64) -> f64 {
    match kind {
        Scalar::U32 => f64::from(n as u32),
        _ => f64::from(n as i32),
    }
}

/// The low 32 bits of `n` truncated. Integers wrap, so a value out of range
/// keeps its low bits; NaN and the infinities have none and give 0.
fn low_bits(n: f64) -> u32 {
    if !n.is_finite() {
        return 0;
    }
    n.trunc().rem_euclid(4_294_967_296.0) as u32
}

/// A number as a value of `kind`, as an arithmetic result is: f32s round,
/// integers wrap.
#[inline]
pub fn as_kind(kind: Scalar, n: f64) -> f64 {
    match kind {
        Scalar::I32 => f64::from(low_bits(n) as i32),
        Scalar::U32 => f64::from(low_bits(n)),
        Scalar::Bool => f64::from(u8::from(n != 0.0)),
        Scalar::F32 => f64::from(n as f32),
    }
}

/// A number of kind `source` as `kind`, as [`convert`] takes each component.
#[inline]
fn convert_scalar(kind: Scalar, source: Scalar, n: f64) -> f64 {
    match (kind, source) {
        (Scalar::I32, Scalar::F32) => f64::from(n as i32),
        (Scalar::U32, Scalar::F32) => f64::from(n as u32),
        _ => as_kind(kind, n),
    }
}

/// A value of type `from` as `to`, the way WGSL's conversion constructors
/// take it: an f32 saturates to an integer, and an integer reinterprets the
/// other integer's bits. Converting by the source type is what makes
/// `to-uint(-1)` the top u32.
pub fn convert(value: &[f64], from: Ty, to: Ty) -> Value {
    (0..to.components())
        .map(|i| convert_scalar(to.kind, from.kind, lane_of(value, i)))
        .collect()
}

/// A value as `ty`: its width and kind.
pub fn coerce(value: &[f64], ty: Ty) -> Value {
    (0..ty.components())
        .map(|i| as_kind(ty.kind, lane_of(value, i)))
        .collect()
}

/// WGSL's `sign`: +0 for either zero (WGSL does not keep the sign of zero).
pub fn sign(n: f64) -> f64 {
    if n == 0.0 { 0.0 } else { n.signum() }
}

/// Minimum: a NaN operand gives NaN, and -0 is below +0. WGSL leaves NaN
/// undefined, so the CPU pins it here.
pub fn nan_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        if a.is_sign_negative() { a } else { b }
    } else if a < b {
        a
    } else {
        b
    }
}

/// Maximum, with the same NaN and zero rules as [`nan_min`].
pub fn nan_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        if a.is_sign_positive() { a } else { b }
    } else if a > b {
        a
    } else {
        b
    }
}

/// Power with NaN exponents giving NaN, and ±1 to an infinite power giving
/// NaN, where C and Rust's `powf` give 1. WGSL leaves both undefined.
pub fn pow_pinned(a: f64, b: f64) -> f64 {
    if b == 0.0 {
        1.0
    } else if b.is_nan() || (a.abs() == 1.0 && b.is_infinite()) {
        f64::NAN
    } else {
        a.powf(b)
    }
}

/// The length of a vector.
pub(crate) fn length(v: &[f64]) -> f64 {
    v.iter().map(|n| n * n).sum::<f64>().sqrt()
}

pub(crate) fn is_integer(ty: Ty) -> bool {
    matches!(ty.kind, Scalar::I32 | Scalar::U32)
}
