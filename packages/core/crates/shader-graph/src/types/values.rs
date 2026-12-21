//! WGSL value types: a scalar kind and a component count.
//!
//! Scalar kinds always convert implicitly (int to float is exact, float to int
//! saturates and NaN gives 0, number to bool is `!= 0`); component counts may only
//! grow when linking, and the missing components are zero.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::graph::MAX_ARRAY_LENGTH;

/// Ordered for picking a common kind: float absorbs ints, ints absorb bools.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ScalarKind {
    Bool,
    U32,
    I32,
    F32,
}

impl ScalarKind {
    /// The scalar type's WGSL spelling.
    pub fn name(self) -> &'static str {
        match self {
            ScalarKind::F32 => "f32",
            ScalarKind::I32 => "i32",
            ScalarKind::U32 => "u32",
            ScalarKind::Bool => "bool",
        }
    }

    /// The scalar zero literal, e.g. `0i`.
    pub fn zero(self) -> &'static str {
        match self {
            ScalarKind::F32 => "0.0",
            ScalarKind::I32 => "0i",
            ScalarKind::U32 => "0u",
            ScalarKind::Bool => "false",
        }
    }
}

macro_rules! wgsl_types {
    ($($variant:ident = $name:literal, $kind:ident, $n:literal;)*) => {
        /// A socket's type: a WGSL value type (`F32` comes first, the default
        /// of untyped values), a texture, a fixed-length array of `f32`, or the
        /// workgroup memory a Workgroup Share gives.
        ///
        /// A texture isn't a WGSL value: every Texture socket resolves while
        /// compiling to one image, since WGSL can't return, store or `select`
        /// one. Where a value is wanted its colour at the pixel stands in, so
        /// it counts as a `vec4f` when converted (see `value_type`).
        ///
        /// An array is `array<f32, N>` in WGSL and in group text. It links only
        /// to an array of the same length.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, ts_rs::TS)]
        #[ts(type = "\"f32\" | \"vec2f\" | \"vec3f\" | \"vec4f\" | \"i32\" | \"vec2i\" | \"vec3i\" | \"vec4i\" | \"u32\" | \"vec2u\" | \"vec3u\" | \"vec4u\" | \"bool\" | \"vec2b\" | \"vec3b\" | \"vec4b\" | \"texture\" | \"shared\" | `array<f32, ${number}>`")]
        pub enum WgslType {
            $($variant,)*
            Texture,
            Array(u32),
            Shared,
        }

        impl WgslType {
            /// Every value type: the sockets' types but the texture and arrays.
            pub const ALL: [WgslType; 16] = [$(WgslType::$variant,)*];

            /// The type's identifier, as saved files and group text spell it.
            pub fn id(self) -> String {
                match self {
                    $(WgslType::$variant => $name.to_owned(),)*
                    WgslType::Texture => "texture".to_owned(),
                    WgslType::Array(n) => format!("array<f32, {n}>"),
                    WgslType::Shared => "shared".to_owned(),
                }
            }

            pub const fn kind(self) -> ScalarKind {
                match self {
                    $(WgslType::$variant => ScalarKind::$kind,)*
                    WgslType::Texture | WgslType::Array(_) | WgslType::Shared => ScalarKind::F32,
                }
            }

            /// An array has one component: it's no vector, so the width rules never widen it.
            pub const fn components(self) -> usize {
                match self {
                    $(WgslType::$variant => $n,)*
                    WgslType::Texture | WgslType::Array(_) | WgslType::Shared => 1,
                }
            }

            pub fn from_id(id: &str) -> Option<WgslType> {
                match id {
                    $($name => Some(WgslType::$variant),)*
                    "texture" => Some(WgslType::Texture),
                    "shared" => Some(WgslType::Shared),
                    _ => parse_array(id).map(WgslType::Array),
                }
            }
        }
    };
}

wgsl_types! {
    F32 = "f32", F32, 1;
    Vec2f = "vec2f", F32, 2;
    Vec3f = "vec3f", F32, 3;
    Vec4f = "vec4f", F32, 4;
    I32 = "i32", I32, 1;
    Vec2i = "vec2i", I32, 2;
    Vec3i = "vec3i", I32, 3;
    Vec4i = "vec4i", I32, 4;
    U32 = "u32", U32, 1;
    Vec2u = "vec2u", U32, 2;
    Vec3u = "vec3u", U32, 3;
    Vec4u = "vec4u", U32, 4;
    Bool = "bool", Bool, 1;
    Vec2b = "vec2b", Bool, 2;
    Vec3b = "vec3b", Bool, 3;
    Vec4b = "vec4b", Bool, 4;
}

/// `array<f32, N>`, with N from 1 to `MAX_ARRAY_LENGTH`.
fn parse_array(id: &str) -> Option<u32> {
    let inner = id.strip_prefix("array<")?.strip_suffix('>')?;
    let (element, length) = inner.split_once(',')?;
    if element.trim() != "f32" {
        return None;
    }
    let length: u32 = length.trim().parse().ok()?;
    (1..=MAX_ARRAY_LENGTH).contains(&length).then_some(length)
}

impl fmt::Display for WgslType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.id())
    }
}

impl Serialize for WgslType {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.id())
    }
}

impl<'de> Deserialize<'de> for WgslType {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let id = String::deserialize(deserializer)?;
        WgslType::from_id(&id).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "\"{id}\" isn't a type; write a WGSL type such as \"vec3f\" or \"array<f32, 512>\""
            ))
        })
    }
}

/// The schema of a type's spelling: a value type's id, the texture's, or an array's.
fn type_schema(ids: Vec<String>) -> schemars::Schema {
    schemars::json_schema!({
        "anyOf": [
            { "type": "string", "enum": ids },
            { "type": "string", "pattern": "^array<f32, [1-9][0-9]*>$" }
        ]
    })
}

impl schemars::JsonSchema for WgslType {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "WgslType".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let mut ids: Vec<String> = WgslType::ALL.iter().map(|t| t.id()).collect();
        ids.push(WgslType::Texture.id());
        ids.push(WgslType::Shared.id());
        type_schema(ids)
    }
}

/// Schema-only stand-in for `WgslType` where deserialisers reject textures, so the
/// schema lists the value types and arrays alone.
pub struct ValueWgslType;

impl schemars::JsonSchema for ValueWgslType {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ValueWgslType".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        type_schema(WgslType::ALL.iter().map(|t| t.id()).collect())
    }
}

/// Schema-only stand-in for the type of a Custom WGSL input: the value types, arrays and the texture.
pub struct InputWgslType;

impl schemars::JsonSchema for InputWgslType {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "InputWgslType".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let mut ids: Vec<String> = WgslType::ALL.iter().map(|t| t.id()).collect();
        ids.push(WgslType::Texture.id());
        type_schema(ids)
    }
}

use WgslType::*;

/// What a socket can carry: the value types and the texture. Workgroup memory
/// isn't offered to families: only Workgroup Share and Read have such sockets.
pub const SOCKET_TYPES: [WgslType; 17] = [
    F32, Vec2f, Vec3f, Vec4f, I32, Vec2i, Vec3i, Vec4i, U32, Vec2u, Vec3u, Vec4u, Bool, Vec2b,
    Vec3b, Vec4b, Texture,
];

pub const FLOAT_TYPES: &[WgslType] = &[F32, Vec2f, Vec3f, Vec4f];
pub const INT_TYPES: &[WgslType] = &[I32, Vec2i, Vec3i, Vec4i];
pub const UINT_TYPES: &[WgslType] = &[U32, Vec2u, Vec3u, Vec4u];
pub const BOOL_TYPES: &[WgslType] = &[Bool, Vec2b, Vec3b, Vec4b];
pub const FLOAT_VEC_TYPES: &[WgslType] = &[Vec2f, Vec3f, Vec4f];
pub const VEC_TYPES: &[WgslType] = &[
    Vec2f, Vec3f, Vec4f, Vec2i, Vec3i, Vec4i, Vec2u, Vec3u, Vec4u, Vec2b, Vec3b, Vec4b,
];
/// Types supporting arithmetic. Float first so unconnected inputs default to f32.
pub const NUMERIC_TYPES: &[WgslType] = &[
    F32, Vec2f, Vec3f, Vec4f, I32, Vec2i, Vec3i, Vec4i, U32, Vec2u, Vec3u, Vec4u,
];
pub const SIGNED_TYPES: &[WgslType] = &[F32, Vec2f, Vec3f, Vec4f, I32, Vec2i, Vec3i, Vec4i];
pub const INTEGER_TYPES: &[WgslType] = &[I32, Vec2i, Vec3i, Vec4i, U32, Vec2u, Vec3u, Vec4u];

/// Named sets of types, e.g. for what a group's type variable may take.
pub struct TypeSet {
    pub id: &'static str,
    pub label: &'static str,
    pub types: &'static [WgslType],
}

pub const TYPE_SETS: &[TypeSet] = &[
    TypeSet {
        id: "float",
        label: "Float",
        types: FLOAT_TYPES,
    },
    TypeSet {
        id: "int",
        label: "Integer",
        types: INT_TYPES,
    },
    TypeSet {
        id: "uint",
        label: "Unsigned",
        types: UINT_TYPES,
    },
    TypeSet {
        id: "bool",
        label: "Boolean",
        types: BOOL_TYPES,
    },
    TypeSet {
        id: "signed",
        label: "Signed number",
        types: SIGNED_TYPES,
    },
    TypeSet {
        id: "number",
        label: "Any number",
        types: NUMERIC_TYPES,
    },
    TypeSet {
        id: "any",
        label: "Any",
        types: &WgslType::ALL,
    },
];

/// The type with the given kind and component count (clamped to 1..=4).
pub fn make_type(kind: ScalarKind, components: usize) -> WgslType {
    let n = components.clamp(1, 4);
    WgslType::ALL
        .into_iter()
        .find(|t| t.kind() == kind && t.components() == n)
        .expect("every kind has every width")
}

impl WgslType {
    pub const fn is_texture(self) -> bool {
        matches!(self, Texture)
    }

    pub const fn is_array(self) -> bool {
        matches!(self, Array(_))
    }

    /// Workgroup memory: a Workgroup Share's output, which only the same type links to.
    pub const fn is_shared(self) -> bool {
        matches!(self, Shared)
    }

    /// The value a socket gives where one is wanted: a texture's colour at the pixel.
    pub const fn value_type(self) -> WgslType {
        if self.is_texture() { Vec4f } else { self }
    }

    /// The spelling in WGSL source. Bool vectors have no predeclared alias.
    pub fn wgsl_name(self) -> String {
        if self.is_texture() {
            return Vec4f.id().to_owned();
        }
        if self.kind() == ScalarKind::Bool && self.components() > 1 {
            format!("vec{}<bool>", self.components())
        } else {
            self.id().to_owned()
        }
    }

    /// The zero value, e.g. `vec3f()`.
    pub fn zero(self) -> String {
        format!("{}()", self.wgsl_name())
    }
}

/// `select(f, t, c)` for values of `value` type, written so GLSL ES 3.00 can
/// translate it. naga writes a vector select as `mix`, which GLSL takes only
/// for floats, so a vector condition over int or bool values selects lane by
/// lane. `cond_is_vector` says whether `c` is a bool vector.
pub fn select_expr(value: WgslType, f: &str, t: &str, c: &str, cond_is_vector: bool) -> String {
    if !cond_is_vector || value.components() == 1 || value.kind() == ScalarKind::F32 {
        return format!("select({f}, {t}, {c})");
    }
    let lanes: Vec<String> = SWIZZLE[..value.components()]
        .iter()
        .map(|s| format!("select(({f}).{s}, ({t}).{s}, ({c}).{s})"))
        .collect();
    format!("{}({})", value.wgsl_name(), lanes.join(", "))
}

/// Whether `source` may be linked to an input of `target` type. Component
/// counts may only grow. A texture links to a texture, or to a float value,
/// which samples it at the pixel (its colour, or the components a narrower
/// value keeps); any value links to a texture: it's rendered to one.
pub fn is_connection_compatible(source: WgslType, target: WgslType) -> bool {
    if source.is_array() || target.is_array() || source.is_shared() || target.is_shared() {
        return source == target;
    }
    if target.is_texture() {
        return true;
    }
    if source.is_texture() {
        return target.kind() == ScalarKind::F32 && target != Vec2f;
    }
    source.components() <= target.components()
}

const SWIZZLE: [&str; 4] = ["x", "y", "z", "w"];

/// An expression converting `expr` (of `source` type) for use where `target`
/// is expected: kind changes use constructors, scalars splat, narrower
/// vectors are padded with zeros and wider ones truncated by a swizzle.
pub fn convert_var(expr: &str, source: WgslType, target: WgslType) -> String {
    if source == target {
        return expr.to_owned();
    }
    let (from_kind, from_n) = (source.kind(), source.components());
    let (to_kind, to_n) = (target.kind(), target.components());
    let target_name = target.wgsl_name();

    if from_n == 1 {
        let scalar = if from_kind == to_kind {
            expr.to_owned()
        } else {
            format!("{}({expr})", to_kind.name())
        };
        return if to_n == 1 {
            scalar
        } else {
            format!("{target_name}({scalar})")
        };
    }

    if from_n > to_n {
        let narrowed = format!("{expr}.{}", SWIZZLE[..to_n].concat());
        return convert_var(&narrowed, make_type(from_kind, to_n), target);
    }

    let same_width = make_type(to_kind, from_n);
    let converted = if from_kind == to_kind {
        expr.to_owned()
    } else {
        format!("{}({expr})", same_width.wgsl_name())
    };
    if from_n == to_n {
        return converted;
    }
    let mut parts = vec![converted];
    parts.extend((0..to_n - from_n).map(|_| to_kind.zero().to_owned()));
    format!("{target_name}({})", parts.join(", "))
}

/// The smallest type able to hold both: the widest kind, the most components.
pub fn join_types(a: WgslType, b: WgslType) -> WgslType {
    if a.is_array() {
        return a;
    }
    let kind = a.kind().max(b.kind());
    make_type(kind, a.components().max(b.components()))
}

/// Fit a wanted type into a family of allowed types: keeps the wanted kind
/// when the family has it, then picks the smallest width able to hold it.
pub fn fit_type(wanted: WgslType, allowed: &[WgslType]) -> WgslType {
    if allowed.is_empty() || allowed.contains(&wanted) {
        return wanted;
    }
    let fallback = allowed[0].kind();
    let kind = if allowed.iter().any(|t| t.kind() == wanted.kind()) {
        wanted.kind()
    } else {
        fallback
    };
    let mut same_kind: Vec<_> = allowed
        .iter()
        .copied()
        .filter(|t| t.kind() == kind)
        .collect();
    same_kind.sort_by_key(|t| t.components());
    same_kind
        .iter()
        .copied()
        .find(|t| t.components() >= wanted.components())
        .or(same_kind.last().copied())
        .unwrap_or(allowed[0])
}

/// The type a family resolves to given its linked source types; the family's
/// first type when there are none. A family taking textures is one when
/// every source is: mixed with values, the textures are sampled rather than
/// the values rendered.
pub fn highest_type(candidates: &[WgslType], allowed: &[WgslType]) -> WgslType {
    let fallback = allowed.first().copied().unwrap_or(F32);
    if candidates.is_empty() {
        return fallback;
    }
    // An array's length is part of its type, so arrays are never joined with values. A
    // family of values takes no array: its first type stands, and the link is refused.
    if allowed.iter().any(|t| t.is_array()) {
        return candidates
            .iter()
            .copied()
            .find(|t| t.is_array())
            .unwrap_or(fallback);
    }
    if candidates.iter().any(|t| t.is_array()) {
        return fallback;
    }
    if allowed.contains(&Shared) && candidates.iter().all(|t| t.is_shared()) {
        return Shared;
    }
    if allowed.contains(&Texture) && candidates.iter().all(|t| t.is_texture()) {
        return Texture;
    }
    let values: Vec<WgslType> = allowed
        .iter()
        .copied()
        .filter(|t| !t.is_texture() && !t.is_shared())
        .collect();
    if values.is_empty() && !allowed.is_empty() {
        return fallback;
    }
    let joined = candidates
        .iter()
        .map(|t| t.value_type())
        .reduce(join_types)
        .unwrap_or(fallback);
    if values.is_empty() {
        joined
    } else {
        fit_type(joined, &values)
    }
}

impl From<WgslType> for frame_ir::Ty {
    fn from(ty: WgslType) -> Self {
        // An array has no frame value: a node with no CPU behaviour is computed per pixel.
        let kind = match ty.kind() {
            ScalarKind::F32 => frame_ir::Scalar::F32,
            ScalarKind::I32 => frame_ir::Scalar::I32,
            ScalarKind::U32 => frame_ir::Scalar::U32,
            ScalarKind::Bool => frame_ir::Scalar::Bool,
        };
        frame_ir::Ty::new(kind, ty.components() as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_between_types() {
        assert_eq!(convert_var("x", F32, Vec3f), "vec3f(x)");
        assert_eq!(convert_var("x", I32, F32), "f32(x)");
        assert_eq!(convert_var("v", Vec2f, Vec4f), "vec4f(v, 0.0, 0.0)");
        assert_eq!(convert_var("v", Vec2i, Vec3f), "vec3f(vec2f(v), 0.0)");
        assert_eq!(convert_var("v", Vec4f, F32), "v.x");
        assert_eq!(convert_var("b", Bool, Vec2b), "vec2<bool>(b)");
    }

    #[test]
    fn joins_and_fits() {
        assert_eq!(join_types(I32, Vec2f), Vec2f);
        assert_eq!(join_types(Bool, U32), U32);
        assert_eq!(fit_type(Vec2i, FLOAT_TYPES), Vec2f);
        assert_eq!(fit_type(Vec4f, &[Vec3f]), Vec3f);
        assert_eq!(highest_type(&[], NUMERIC_TYPES), F32);
        assert_eq!(highest_type(&[I32, I32], NUMERIC_TYPES), I32);
    }

    #[test]
    fn type_ids_round_trip() {
        for t in WgslType::ALL.into_iter().chain([Texture, Array(512)]) {
            assert_eq!(WgslType::from_id(&t.id()), Some(t));
            assert_eq!(
                serde_json::to_string(&t).unwrap(),
                format!("\"{}\"", t.id())
            );
            assert_eq!(
                serde_json::from_str::<WgslType>(&format!("\"{}\"", t.id())).unwrap(),
                t
            );
        }
    }

    #[test]
    fn arrays_are_spelled_as_wgsl() {
        assert_eq!(Array(512).id(), "array<f32, 512>");
        assert_eq!(Array(512).wgsl_name(), "array<f32, 512>");
        assert_eq!(Array(4).zero(), "array<f32, 4>()");
        assert_eq!(WgslType::from_id("array<f32,8>"), Some(Array(8)));
        assert_eq!(WgslType::from_id("array<f32, 0>"), None);
        assert_eq!(WgslType::from_id("array<f32, 4097>"), None);
        assert_eq!(WgslType::from_id("array<i32, 4>"), None);
        assert_eq!(WgslType::from_id("array<f32>"), None);
        assert!(serde_json::from_str::<WgslType>("\"array<vec2f, 4>\"").is_err());
    }

    #[test]
    fn arrays_link_only_to_arrays_of_their_length() {
        assert!(is_connection_compatible(Array(8), Array(8)));
        assert!(!is_connection_compatible(Array(8), Array(16)));
        for other in [F32, Vec4f, Texture] {
            assert!(!is_connection_compatible(Array(8), other), "{other}");
            assert!(!is_connection_compatible(other, Array(8)), "{other}");
        }
    }

    #[test]
    fn arrays_are_never_joined_with_values() {
        assert_eq!(join_types(Array(8), F32), Array(8));
        assert_eq!(highest_type(&[Array(8)], &[F32, Vec2f]), F32);
        assert_eq!(highest_type(&[F32], &[Array(8)]), Array(8));
        assert_eq!(highest_type(&[Array(16)], &[Array(8)]), Array(16));
    }
}
