use std::borrow::Cow;
use std::collections::BTreeMap;

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::values::{BufferElement, InputWgslType, ScalarKind, ValueWgslType, WgslType};
use crate::graph::FrameTint;
use crate::graph::{MAX_CASES, MAX_ITERATIONS};
use crate::passes::{ItemSizeMode, TextureFormat};

/// A type a value can have: a texture or a buffer isn't one (a socket's type only).
fn checked_value_type<E: serde::de::Error>(ty: WgslType) -> Result<WgslType, E> {
    if ty.is_texture() {
        Err(E::custom("a texture is not a value type"))
    } else if ty.is_buffer() {
        Err(E::custom("a buffer is not a value type"))
    } else {
        Ok(ty)
    }
}

fn value_types<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<WgslType>, D::Error> {
    Vec::<WgslType>::deserialize(deserializer)?
        .into_iter()
        .map(checked_value_type)
        .collect()
}

fn optional_value_types<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<WgslType>>, D::Error> {
    Option::<Vec<WgslType>>::deserialize(deserializer)?
        .map(|types| types.into_iter().map(checked_value_type).collect())
        .transpose()
}

fn value_handles<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<HandleDef>, D::Error> {
    let handles = Vec::<HandleDef>::deserialize(deserializer)?;
    for handle in &handles {
        checked_value_type::<D::Error>(handle.ty)?;
    }
    Ok(handles)
}

fn texture_format_id<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let id = Option::<String>::deserialize(deserializer)?;
    match &id {
        Some(name) if TextureFormat::from_id(name).is_none() => Err(serde::de::Error::custom(
            format!("\"{name}\" is not a texture format"),
        )),
        _ => Ok(id),
    }
}

fn item_size_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    let id = Option::<String>::deserialize(deserializer)?;
    match &id {
        Some(name) if ItemSizeMode::parse(Some(name)).is_none() => Err(serde::de::Error::custom(
            format!("\"{name}\" is not an item size"),
        )),
        _ => Ok(id),
    }
}

pub(crate) fn max_iterations_bound<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u32>, D::Error> {
    let count = Option::<u32>::deserialize(deserializer)?;
    match count {
        Some(n) if n > MAX_ITERATIONS => Err(serde::de::Error::custom(format!(
            "maxIterations is at most {MAX_ITERATIONS}"
        ))),
        _ => Ok(count),
    }
}

pub(crate) fn cases_bound<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u32>, D::Error> {
    let count = Option::<u32>::deserialize(deserializer)?;
    match count {
        Some(n) if !(1..=MAX_CASES).contains(&n) => Err(serde::de::Error::custom(format!(
            "cases is between 1 and {MAX_CASES}"
        ))),
        _ => Ok(count),
    }
}

/// One component of an input value.
#[derive(
    ts_rs::TS, Clone, Copy, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(untagged)]
pub enum ScalarValue {
    Bool(bool),
    Num(f64),
}

impl ScalarValue {
    pub fn as_f64(self) -> f64 {
        match self {
            ScalarValue::Bool(b) => f64::from(u8::from(b)),
            ScalarValue::Num(n) => n,
        }
    }
}

/// Per-component values of a vector input.
#[derive(
    ts_rs::TS, Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[ts(optional_fields)]
#[serde(deny_unknown_fields)]
pub struct VectorValue {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<ScalarValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<ScalarValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub z: Option<ScalarValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub w: Option<ScalarValue>,
}

impl VectorValue {
    pub fn component(&self, index: usize) -> Option<ScalarValue> {
        [self.x, self.y, self.z, self.w]
            .get(index)
            .copied()
            .flatten()
    }

    pub fn set(&mut self, index: usize, value: ScalarValue) {
        match index {
            0 => self.x = Some(value),
            1 => self.y = Some(value),
            2 => self.z = Some(value),
            _ => self.w = Some(value),
        }
    }
}

/// The value an input holds while unlinked: a scalar (which fills every
/// component of a vector) or per-component values.
#[derive(
    ts_rs::TS, Clone, Copy, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(untagged)]
pub enum InputValue {
    Scalar(ScalarValue),
    Vector(VectorValue),
}

impl From<f64> for InputValue {
    fn from(n: f64) -> Self {
        InputValue::Scalar(ScalarValue::Num(n))
    }
}

impl From<i32> for InputValue {
    fn from(n: i32) -> Self {
        InputValue::Scalar(ScalarValue::Num(f64::from(n)))
    }
}

impl From<i64> for InputValue {
    fn from(n: i64) -> Self {
        InputValue::Scalar(ScalarValue::Num(n as f64))
    }
}

impl From<bool> for InputValue {
    fn from(b: bool) -> Self {
        InputValue::Scalar(ScalarValue::Bool(b))
    }
}

impl InputValue {
    pub fn vector(components: &[f64]) -> Self {
        let mut v = VectorValue::default();
        for (i, c) in components.iter().enumerate() {
            v.set(i, ScalarValue::Num(*c));
        }
        InputValue::Vector(v)
    }

    /// One component as a number; a scalar fills all of them.
    pub fn component(&self, index: usize) -> f64 {
        match self {
            InputValue::Scalar(s) => s.as_f64(),
            InputValue::Vector(v) => v.component(index).map_or(0.0, ScalarValue::as_f64),
        }
    }

    /// The value as a stored enum / count: its first component, truncated.
    pub fn as_i64(&self) -> i64 {
        self.component(0).trunc() as i64
    }

    /// Whether every component is zero: the value an unlinked input reads as.
    pub fn is_zero(&self) -> bool {
        match self {
            InputValue::Scalar(s) => s.as_f64() == 0.0,
            InputValue::Vector(v) => [v.x, v.y, v.z, v.w]
                .iter()
                .all(|c| c.is_none_or(|c| c.as_f64() == 0.0)),
        }
    }
}

/// How a group input of a colour type is edited on group nodes.
#[derive(
    ts_rs::TS, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum ColorDisplay {
    Swatch,
    Wheel,
}

/// One case of an enum. `value` is what's stored and compiled: it stays the
/// same when cases are renamed or reordered.
#[derive(ts_rs::TS, Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[ts(optional_fields)]
pub struct EnumVariant {
    pub value: i64,
    pub label: String,
    /// The name text calls the variant, where it isn't the label in snake case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// On an enum input with `variants_by`: the types of that variable the
    /// variant is offered for, all of them without.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_value_types"
    )]
    #[schemars(with = "Option<Vec<ValueWgslType>>")]
    pub types: Option<Vec<WgslType>>,
    /// The value of the variant the instance acts as when an input this variant needs per
    /// frame is given a value that varies per pixel. The stored value stays this one.
    #[serde(
        default,
        rename = "fallsBackTo",
        skip_serializing_if = "Option::is_none"
    )]
    pub falls_back_to: Option<i64>,
}

impl EnumVariant {
    pub fn new(value: i64, label: impl Into<String>) -> Self {
        Self {
            value,
            label: label.into(),
            key: None,
            types: None,
            falls_back_to: None,
        }
    }
}

/// The variants of a checkbox.
pub fn toggle_variants() -> Vec<EnumVariant> {
    vec![EnumVariant::new(0, "Off"), EnumVariant::new(1, "On")]
}

/// Variants of a group's enum input, by the input's handle id and the variants' values:
/// an input it owns is shown while one of them is picked.
#[derive(ts_rs::TS, Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[ts(optional_fields)]
#[serde(rename_all = "camelCase")]
pub struct InputOwner {
    pub enum_id: String,
    pub values: Vec<i64>,
}

impl InputOwner {
    pub fn new(enum_id: impl Into<String>, values: &[i64]) -> Self {
        Self {
            enum_id: enum_id.into(),
            values: values.to_vec(),
        }
    }

    pub fn has(&self, value: i64) -> bool {
        self.values.contains(&value)
    }
}

/// Some of the types of a group's type variable, by the variable's id.
#[derive(ts_rs::TS, Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[ts(optional_fields)]
pub struct TypeOwner {
    pub variable: String,
    #[schemars(with = "Vec<ValueWgslType>")]
    #[serde(deserialize_with = "value_types")]
    pub types: Vec<WgslType>,
}

/// A type a group's sockets share: each group node gives it one of `types`,
/// inferred from what's linked to those sockets (or picked on the node).
#[derive(ts_rs::TS, Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[ts(optional_fields)]
pub struct TypeVariable {
    pub id: String,
    /// The key a group's builder named it by, which its id is derived from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub name: String,
    /// The types it may take; the first one when nothing decides.
    #[schemars(with = "Vec<ValueWgslType>")]
    #[serde(deserialize_with = "value_types")]
    pub types: Vec<WgslType>,
}

/// What a group socket carries: a fixed type, the type of one of the group's
/// type variables, or (on an output) whatever reaches it inside. An inferred
/// socket is saved without a `type` at all.
#[derive(ts_rs::TS, Clone, Debug, PartialEq)]
pub enum HandleType {
    Fixed(WgslType),
    Variable { variable: String },
    Inferred,
}

/// The saved form of a socket type that names a type variable: `{"variable": id}`.
#[derive(Serialize)]
struct VariableRefOut<'a> {
    variable: &'a str,
}

#[derive(Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(untagged)]
pub enum SavedHandleType {
    Fixed(WgslType),
    Variable(VariableRef),
}

#[derive(Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VariableRef {
    variable: String,
}

impl Serialize for HandleType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Fixed(ty) => ty.serialize(serializer),
            Self::Variable { variable } => VariableRefOut { variable }.serialize(serializer),
            Self::Inferred => Err(serde::ser::Error::custom(
                "an inferred type is saved by omitting it",
            )),
        }
    }
}

impl JsonSchema for HandleType {
    fn schema_name() -> Cow<'static, str> {
        "HandleType".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        SavedHandleType::json_schema(generator)
    }
}

impl<'de> Deserialize<'de> for HandleType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match SavedHandleType::deserialize(deserializer)? {
            SavedHandleType::Fixed(ty) => Self::Fixed(ty),
            SavedHandleType::Variable(VariableRef { variable }) => Self::Variable { variable },
        })
    }
}

/// A socket type the saved form may leave out. A socket without one takes `omitted`'s type.
pub trait OmittableType: Sized {
    fn omitted() -> Option<Self>;
    fn is_omitted(&self) -> bool;
}

impl OmittableType for WgslType {
    fn omitted() -> Option<Self> {
        None
    }

    fn is_omitted(&self) -> bool {
        false
    }
}

impl OmittableType for HandleType {
    fn omitted() -> Option<Self> {
        Some(Self::Inferred)
    }

    fn is_omitted(&self) -> bool {
        matches!(self, Self::Inferred)
    }
}

impl From<WgslType> for HandleType {
    fn from(t: WgslType) -> Self {
        HandleType::Fixed(t)
    }
}

impl HandleType {
    pub fn inferred() -> Self {
        HandleType::Inferred
    }

    pub fn is_inferred(&self) -> bool {
        matches!(self, HandleType::Inferred)
    }

    pub fn variable(&self) -> Option<&str> {
        match self {
            HandleType::Variable { variable } => Some(variable),
            _ => None,
        }
    }

    pub fn fixed(&self) -> Option<WgslType> {
        match self {
            HandleType::Fixed(t) => Some(*t),
            _ => None,
        }
    }
}

/// The types a group's variables take for one group node, by variable id.
pub type TypeBindings = BTreeMap<String, WgslType>;

/// The type a socket has with `bindings`; an inferred one is `None` (it's resolved).
pub fn bound_type(
    ty: &HandleType,
    variables: &[TypeVariable],
    bindings: &TypeBindings,
) -> Option<WgslType> {
    match ty {
        HandleType::Fixed(t) => Some(*t),
        HandleType::Inferred => None,
        HandleType::Variable { variable } => Some(
            bindings
                .get(variable)
                .copied()
                .or_else(|| {
                    variables
                        .iter()
                        .find(|v| &v.id == variable)?
                        .types
                        .first()
                        .copied()
                })
                .unwrap_or(WgslType::F32),
        ),
    }
}

/// A socket of a Custom WGSL node, a group's interface or a zone's items.
/// Saved as a `HandleFile`, whose `type` is omitted for an inferred socket.
#[derive(ts_rs::TS, Clone, Debug, PartialEq)]
pub struct Handle<T> {
    /// Stable: what edges' handles reference.
    pub id: String,
    /// On a group's interface socket: the key its builder named it by, which
    /// `id` is derived from.
    pub key: Option<String>,
    pub label: String,
    pub ty: T,
    /// On a group input: makes it an enum input choosing among these (a u32),
    /// or a bool edited as a checkbox.
    pub variants: Option<Vec<EnumVariant>>,
    /// An integer group input whose value is compiled in, as an enum's is.
    pub compiled: Option<bool>,
    /// The variant of one of the group's enum inputs it belongs to.
    pub owner: Option<InputOwner>,
    /// The types of one of the group's type variables it's shown for.
    pub type_owner: Option<TypeOwner>,
    /// On an enum input: the id of the type variable deciding which variants are offered.
    pub variants_by: Option<String>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub display: Option<ColorDisplay>,
    /// On a group output: added to preview a node inside the group.
    pub viewer: Option<bool>,
    /// Set on a compute zone's item that is a buffer, not a texture: `ty` is
    /// then its element.
    pub buffer: Option<BufferMode>,
    /// A zone item's texture format and size mode, by their saved ids.
    pub format: Option<String>,
    pub size: Option<String>,
}

/// The saved form of a `Handle`: its `type` is absent when the socket's is inferred.
#[derive(Serialize, Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", bound(deserialize = "T: Deserialize<'de>"))]
pub struct HandleFile<T> {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    label: String,
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    ty: Option<T>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    variants: Option<Vec<EnumVariant>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    compiled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner: Option<InputOwner>,
    #[ts(rename = "typeOwner")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    type_owner: Option<TypeOwner>,
    #[ts(rename = "variantsBy")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    variants_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    display: Option<ColorDisplay>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    viewer: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    buffer: Option<BufferMode>,
    #[ts(as = "Option<TextureFormat>")]
    #[schemars(with = "Option<TextureFormat>")]
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "texture_format_id"
    )]
    format: Option<String>,
    #[ts(as = "Option<ItemSizeMode>")]
    #[schemars(with = "Option<ItemSizeMode>")]
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "item_size_id"
    )]
    size: Option<String>,
}

impl<T: OmittableType> From<Handle<T>> for HandleFile<T> {
    fn from(h: Handle<T>) -> Self {
        Self {
            id: h.id,
            key: h.key,
            label: h.label,
            ty: (!h.ty.is_omitted()).then_some(h.ty),
            variants: h.variants,
            compiled: h.compiled,
            owner: h.owner,
            type_owner: h.type_owner,
            variants_by: h.variants_by,
            min: h.min,
            max: h.max,
            display: h.display,
            viewer: h.viewer,
            buffer: h.buffer,
            format: h.format,
            size: h.size,
        }
    }
}

impl<T: OmittableType> TryFrom<HandleFile<T>> for Handle<T> {
    type Error = String;

    fn try_from(f: HandleFile<T>) -> Result<Self, Self::Error> {
        let ty = match f.ty {
            Some(ty) => ty,
            None => T::omitted().ok_or("a socket needs a type")?,
        };
        Ok(Self {
            id: f.id,
            key: f.key,
            label: f.label,
            ty,
            variants: f.variants,
            compiled: f.compiled,
            owner: f.owner,
            type_owner: f.type_owner,
            variants_by: f.variants_by,
            min: f.min,
            max: f.max,
            display: f.display,
            viewer: f.viewer,
            buffer: f.buffer,
            format: f.format,
            size: f.size,
        })
    }
}

impl<T: OmittableType + Clone + Serialize> Serialize for Handle<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        HandleFile::from(self.clone()).serialize(serializer)
    }
}

impl<T: JsonSchema> JsonSchema for Handle<T> {
    fn schema_name() -> Cow<'static, str> {
        format!("Handle_for_{}", T::schema_name()).into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        HandleFile::<T>::json_schema(generator)
    }
}

impl<'de, T: OmittableType + Deserialize<'de>> Deserialize<'de> for Handle<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let file = HandleFile::<T>::deserialize(deserializer)?;
        Self::try_from(file).map_err(serde::de::Error::custom)
    }
}

impl<T> Handle<T> {
    pub fn new(id: impl Into<String>, label: impl Into<String>, ty: T) -> Self {
        Self {
            id: id.into(),
            key: None,
            label: label.into(),
            ty,
            variants: None,
            compiled: None,
            owner: None,
            type_owner: None,
            variants_by: None,
            min: None,
            max: None,
            display: None,
            viewer: None,
            buffer: None,
            format: None,
            size: None,
        }
    }
}

/// What an invocation's write does to an element of a buffer item.
#[derive(
    ts_rs::TS,
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum BufferMode {
    #[default]
    Write,
    /// The rest combine atomically, on `i32` and `u32` elements only.
    Add,
    Min,
    Max,
}

impl BufferMode {
    pub const ALL: [BufferMode; 4] = [Self::Write, Self::Add, Self::Min, Self::Max];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Write => "write",
            Self::Add => "add",
            Self::Min => "min",
            Self::Max => "max",
        }
    }

    pub const fn is_atomic(self) -> bool {
        !matches!(self, Self::Write)
    }

    /// Whether a buffer of `element` can be written this way.
    pub const fn takes(self, element: BufferElement) -> bool {
        !self.is_atomic() || matches!(element, BufferElement::I32 | BufferElement::U32)
    }

    /// The word every four bytes of a buffer hold before a dispatch writes
    /// it: what leaves a value combined with it as it is.
    pub const fn fill(self, element: BufferElement) -> u32 {
        let signed = matches!(element, BufferElement::I32);
        match self {
            Self::Write | Self::Add => 0,
            Self::Min if signed => i32::MAX as u32,
            Self::Min => u32::MAX,
            Self::Max if signed => i32::MIN as u32,
            Self::Max => 0,
        }
    }
}

/// A Custom WGSL node's socket.
pub type HandleDef = Handle<WgslType>;
/// A socket of a group's boundary node: its type may be decided per group node.
pub type GroupHandleDef = Handle<HandleType>;
/// A zone's state item: a fixed type; in a group, a variable's; or (inferred)
/// the type of its initial value.
pub type ZoneItem = Handle<HandleType>;

impl GroupHandleDef {
    /// Whether an integer input's value can be compiled in.
    pub fn can_compile(&self) -> bool {
        self.variants.is_none()
            && matches!(self.ty, HandleType::Fixed(WgslType::I32 | WgslType::U32))
    }
}

/// A Custom WGSL node's sockets; their labels name them in its code.
#[derive(
    ts_rs::TS, Clone, Debug, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[ts(optional_fields)]
#[serde(deny_unknown_fields)]
pub struct CustomSockets {
    #[ts(as = "Vec<HandleFile<WgslType>>")]
    #[schemars(with = "Vec<Handle<InputWgslType>>")]
    pub inputs: Vec<HandleDef>,
    #[ts(as = "Vec<HandleFile<WgslType>>")]
    #[schemars(with = "Vec<Handle<ValueWgslType>>")]
    #[serde(deserialize_with = "value_handles")]
    pub outputs: Vec<HandleDef>,
}

/// Everything a node stores. Which fields apply depends on the node type.
/// Closed: a key it doesn't name is an error, as the saved format's schema says.
#[derive(
    ts_rs::TS, Clone, Debug, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[ts(optional_fields)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NodeData {
    /// The name the user gave the node, shown instead of its default one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The node's name in group text: a snake-case identifier, unique in its document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Values of the node's unlinked inputs, by input id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[ts(optional = nullable)]
    pub values: BTreeMap<String, InputValue>,
    /// Enum settings shown on the node, by setting key.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[ts(optional = nullable)]
    pub settings: BTreeMap<String, String>,
    /// Types the user forced, by type family key.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[ts(optional = nullable)]
    pub types: BTreeMap<String, WgslType>,
    /// A zone output's state items.
    #[ts(as = "Option<Vec<HandleFile<SavedHandleType>>>")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<ZoneItem>>,
    /// A zone input's partner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_output: Option<String>,
    /// A Repeat Input's iteration safety cap.
    #[schemars(range(max = MAX_ITERATIONS))]
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "max_iterations_bound"
    )]
    pub max_iterations: Option<u32>,
    /// A Repeat Input's unroll flag: its body is emitted once per iteration, when its count is fixed when compiling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unroll: Option<bool>,
    /// How many cases an Index Switch picks among.
    #[schemars(range(min = 1, max = MAX_CASES))]
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "cases_bound"
    )]
    pub cases: Option<u32>,
    /// A Curve node's control points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub curve: Option<Vec<crate::curve::CurvePoint>>,
    /// A Color Ramp's stops; their colours are its inputs' values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ramp: Option<Vec<crate::ramp::RampStop>>,
    /// A Custom WGSL node's function body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// A Custom WGSL node's module-scope code: the constants and functions its body uses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    /// A Custom WGSL node's sockets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sockets: Option<CustomSockets>,
    /// A Frame's note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// A Frame's tint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tint: Option<FrameTint>,
    /// A reroute's links out are drawn as tags on the inputs they reach.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hide_links: Option<bool>,
    /// Only the node's linked sockets are shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hide_unlinked: Option<bool>,
    /// The project asset an Image or Video node reads, by id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    /// How a Video node plays its asset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playback: Option<crate::assets::VideoPlayback>,
}

impl NodeData {
    pub fn with_values<I, V>(values: I) -> Self
    where
        I: IntoIterator<Item = (&'static str, V)>,
        V: Into<InputValue>,
    {
        Self {
            values: values
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.into()))
                .collect(),
            ..Self::default()
        }
    }

    pub fn setting(mut self, key: &str, value: &str) -> Self {
        self.settings.insert(key.to_owned(), value.to_owned());
        self
    }

    /// `self` with `defaults` filled in where it has no value of its own.
    pub fn with_defaults(&self, defaults: &NodeData) -> NodeData {
        let mut data = defaults.clone();
        if self.label.is_some() {
            data.label.clone_from(&self.label);
        }
        if self.name.is_some() {
            data.name.clone_from(&self.name);
        }
        data.items = self.items.clone().or(data.items);
        data.paired_output = self.paired_output.clone().or(data.paired_output);
        data.max_iterations = self.max_iterations.or(data.max_iterations);
        data.unroll = self.unroll.or(data.unroll);
        data.cases = self.cases.or(data.cases);
        data.code = self.code.clone().or(data.code);
        data.module = self.module.clone().or(data.module);
        data.sockets = self.sockets.clone().or(data.sockets);
        data.note = self.note.clone().or(data.note);
        data.tint = self.tint.or(data.tint);
        data.hide_links = self.hide_links.or(data.hide_links);
        data.hide_unlinked = self.hide_unlinked.or(data.hide_unlinked);
        data.asset = self.asset.clone().or(data.asset);
        data.playback = self.playback.or(data.playback);
        data.curve = self.curve.clone().or(data.curve);
        data.ramp = self.ramp.clone().or(data.ramp);
        data.values.extend(self.values.clone());
        data.settings.extend(self.settings.clone());
        if !self.types.is_empty() {
            data.types.clone_from(&self.types);
        }
        data
    }
}

/// A stored enum value as one of `variants`' values: the first variant when
/// nothing is stored or what is stored isn't one.
pub fn enum_value(stored: Option<&InputValue>, variants: &[EnumVariant]) -> Option<i64> {
    let value = stored.map(InputValue::as_i64);
    value
        .and_then(|value| variants.iter().find(|v| v.value == value))
        .or_else(|| variants.first())
        .map(|v| v.value)
}

pub fn scalar_number_of(kind: ScalarKind, value: Option<f64>) -> f64 {
    let raw = value.filter(|v| v.is_finite()).unwrap_or(0.0);
    match kind {
        ScalarKind::Bool => f64::from(u8::from(raw != 0.0)),
        ScalarKind::F32 => raw,
        ScalarKind::I32 => raw.trunc().clamp(f64::from(i32::MIN), f64::from(i32::MAX)),
        ScalarKind::U32 => raw.trunc().clamp(0.0, f64::from(u32::MAX)),
    }
}
