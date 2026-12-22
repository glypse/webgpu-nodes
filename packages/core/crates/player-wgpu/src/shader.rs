//! A pass's program as the renderer binds it: its WGSL and the blocks, textures and
//! samplers its bind group holds. It is parsed from the render plan's wire JSON, the
//! same text the export writes to `project.bin` and the TypeScript runtime reads.

use player_core::commands::FORMAT_NAMES;
use player_plan::Format;
use serde_json::Value;

use crate::error::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BlockBinding {
    pub binding: u32,
    pub size: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SampleType {
    Float,
    UnfilterableFloat,
    Sint,
    Uint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextureBinding {
    pub binding: u32,
    pub sample_type: SampleType,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Filter {
    Linear,
    Nearest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Address {
    Clamp,
    Repeat,
    Mirror,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SamplerBinding {
    pub binding: u32,
    pub filter: Filter,
    pub address: Address,
}

/// A storage texture a compute pass writes, at `binding`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StorageBinding {
    pub binding: u32,
    pub format: Format,
}

/// A storage buffer a pass binds at `binding`, read unless the pass writes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BufferBinding {
    pub binding: u32,
    pub write: bool,
}

/// The entry points of a pass: a render pass's vertex and fragment stages, or a compute pass's entry.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Entries {
    Render {
        vertex: String,
        fragment: String,
    },
    Compute {
        entry: String,
        storage: Vec<StorageBinding>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PassShader {
    pub code: String,
    pub entries: Entries,
    /// The frame block: written per draw, bound with a dynamic offset.
    pub frame: BlockBinding,
    pub uniforms: BlockBinding,
    /// The frame value block: written per draw, bound with a dynamic offset.
    pub frame_values: BlockBinding,
    /// In the order the draw's `textures` list gives them.
    pub textures: Vec<TextureBinding>,
    pub samplers: Vec<SamplerBinding>,
    /// In the order the draw's buffers are bound.
    pub buffers: Vec<BufferBinding>,
}

impl PassShader {
    /// Parses a render pass's `program` object, as `program_json` writes it.
    pub fn from_wire(value: &Value) -> Result<Self, Error> {
        Self::parse(
            value,
            Entries::Render {
                vertex: str_of(value, "vertexEntry")?.to_owned(),
                fragment: str_of(value, "fragmentEntry")?.to_owned(),
            },
        )
    }

    /// Parses a compute pass's `program` object, as `compute_program_json` writes it.
    pub fn from_compute_wire(value: &Value) -> Result<Self, Error> {
        let storage = array(value, "storage")?
            .iter()
            .map(|s| {
                let name = str_of(s, "format")?;
                let format = FORMAT_NAMES
                    .iter()
                    .position(|n| *n == name)
                    .and_then(|i| Format::ALL.get(i).copied())
                    .ok_or_else(|| bad(format!("unknown storage format \"{name}\"")))?;
                Ok(StorageBinding {
                    binding: u32_of(s, "binding")?,
                    format,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        Self::parse(
            value,
            Entries::Compute {
                entry: str_of(value, "entry")?.to_owned(),
                storage,
            },
        )
    }

    fn parse(value: &Value, entries: Entries) -> Result<Self, Error> {
        let block = |key: &str| -> Result<BlockBinding, Error> {
            let block = field(value, key)?;
            Ok(BlockBinding {
                binding: u32_of(block, "binding")?,
                size: u32_of(block, "size")?,
            })
        };
        let textures = array(value, "textures")?
            .iter()
            .map(|t| {
                Ok(TextureBinding {
                    binding: u32_of(t, "binding")?,
                    sample_type: match str_of(t, "sampleType")? {
                        "float" => SampleType::Float,
                        "unfilterable-float" => SampleType::UnfilterableFloat,
                        "sint" => SampleType::Sint,
                        "uint" => SampleType::Uint,
                        other => {
                            return Err(bad(format!("unknown sample type \"{other}\"")));
                        }
                    },
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let samplers = array(value, "samplers")?
            .iter()
            .map(|s| {
                Ok(SamplerBinding {
                    binding: u32_of(s, "binding")?,
                    filter: match str_of(s, "filter")? {
                        "linear" => Filter::Linear,
                        "nearest" => Filter::Nearest,
                        other => return Err(bad(format!("unknown filter \"{other}\""))),
                    },
                    address: match str_of(s, "address")? {
                        "clamp" => Address::Clamp,
                        "repeat" => Address::Repeat,
                        "mirror" => Address::Mirror,
                        other => return Err(bad(format!("unknown address mode \"{other}\""))),
                    },
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        // Absent from a program that has none.
        let buffers = match value.get("buffers") {
            None => Vec::new(),
            Some(_) => array(value, "buffers")?
                .iter()
                .map(|b| {
                    Ok(BufferBinding {
                        binding: u32_of(b, "binding")?,
                        write: field(b, "write")?
                            .as_bool()
                            .ok_or_else(|| bad("\"write\" is not a yes or no".into()))?,
                    })
                })
                .collect::<Result<Vec<_>, Error>>()?,
        };
        Ok(Self {
            code: str_of(value, "code")?.to_owned(),
            entries,
            frame: block("frame")?,
            uniforms: block("uniforms")?,
            frame_values: block("frameValues")?,
            textures,
            samplers,
            buffers,
        })
    }
}

fn bad(message: String) -> Error {
    Error::Project(message)
}

fn field<'v>(value: &'v Value, key: &str) -> Result<&'v Value, Error> {
    value
        .get(key)
        .ok_or_else(|| bad(format!("the program has no \"{key}\"")))
}

fn array<'v>(value: &'v Value, key: &str) -> Result<&'v Vec<Value>, Error> {
    field(value, key)?
        .as_array()
        .ok_or_else(|| bad(format!("\"{key}\" is not a list")))
}

fn str_of<'v>(value: &'v Value, key: &str) -> Result<&'v str, Error> {
    field(value, key)?
        .as_str()
        .ok_or_else(|| bad(format!("\"{key}\" is not text")))
}

fn u32_of(value: &Value, key: &str) -> Result<u32, Error> {
    field(value, key)?
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| bad(format!("\"{key}\" is not a whole number")))
}
