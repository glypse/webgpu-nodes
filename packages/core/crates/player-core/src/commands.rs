//! The command list a frame is written as, defined once. Each command is
//! `[op, length, fields...]` in little-endian `u32` words, `length` counting the
//! header. Floats are their bit patterns. Texture ids are small integers; `0`
//! is the transparent texture every backend makes at start. Byte offsets are
//! from the data region `Player::data` returns, which holds the uniform blocks
//! and each draw's frame and frame value blocks. The TypeScript reader in
//! `packages/player/src/generated/commands.ts` is generated from `OPS`.

/// A field of a command: a word, a float, or a list of words whose length is an
/// earlier word named `count`.
#[derive(Clone, Copy, Debug)]
pub enum Field {
    U32(&'static str),
    F32(&'static str),
    List {
        name: &'static str,
        count: &'static str,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct Op {
    pub name: &'static str,
    pub code: u32,
    pub fields: &'static [Field],
    pub doc: &'static str,
}

pub const CREATE_TEXTURE: u32 = 1;
pub const FREE_TEXTURE: u32 = 2;
pub const WRITE_UNIFORMS: u32 = 3;
pub const DRAW: u32 = 4;
pub const GENERATE_MIPS: u32 = 5;
pub const PRESENT: u32 = 6;
pub const REQUEST_MEDIA: u32 = 7;
pub const WRITE_ARRAY: u32 = 8;
pub const DISPATCH: u32 = 9;
pub const CREATE_BUFFER: u32 = 10;
pub const FILL_BUFFER: u32 = 11;
pub const BIND_BUFFERS: u32 = 12;
pub const COPY_BUFFER: u32 = 13;
pub const DRAW_SURFACE: u32 = 14;
pub const WRITE_BUFFER: u32 = 15;

/// `PRESENT`'s target kinds.
pub const TARGET_TEXTURE: u32 = 0;
pub const TARGET_SURFACE: u32 = 1;
/// `PRESENT`'s colour spaces.
pub const COLOUR_SRGB: u32 = 0;
pub const COLOUR_DISPLAY_P3: u32 = 1;
/// `REQUEST_MEDIA`'s flags.
pub const MEDIA_VIDEO: u32 = 1;
pub const MEDIA_WAIT: u32 = 2;

pub const OPS: &[Op] = &[
    Op {
        name: "createTexture",
        code: CREATE_TEXTURE,
        doc: "Makes texture `texture`, `width` by `height` texels of `format` (an index into FORMATS), with `levels` mip levels. `copySource` is 1 when it's read back, `storage` is 1 when a compute pass writes it.",
        fields: &[
            Field::U32("texture"),
            Field::U32("width"),
            Field::U32("height"),
            Field::U32("format"),
            Field::U32("levels"),
            Field::U32("copySource"),
            Field::U32("storage"),
        ],
    },
    Op {
        name: "freeTexture",
        code: FREE_TEXTURE,
        doc: "Destroys `texture`. Work already recorded that reads it still completes.",
        fields: &[Field::U32("texture")],
    },
    Op {
        name: "writeUniforms",
        code: WRITE_UNIFORMS,
        doc: "Writes the `length` bytes at `offset` as the uniform block of `program`.",
        fields: &[
            Field::U32("program"),
            Field::U32("offset"),
            Field::U32("length"),
        ],
    },
    Op {
        name: "draw",
        code: DRAW,
        doc: "Draws `program` into `targets` (a colour attachment each, `width` by `height`), reading `textures` in the program's order. `frame` and `values` are the blocks' offsets; their sizes are the program's. Samplers are the program's own.",
        fields: &[
            Field::U32("program"),
            Field::U32("width"),
            Field::U32("height"),
            Field::U32("frame"),
            Field::U32("values"),
            Field::U32("targetCount"),
            Field::U32("textureCount"),
            Field::List {
                name: "targets",
                count: "targetCount",
            },
            Field::List {
                name: "textures",
                count: "textureCount",
            },
        ],
    },
    Op {
        name: "drawSurface",
        code: DRAW_SURFACE,
        doc: "Draws `program` straight into surface `surface`, encoded for `colorSpace` (an index into COLOUR_SPACES) and premultiplied when `premultiply` is 1: the last pass's draw and its present in one command, sent when the frame is direct. `frame` and `values` are as for `draw`; `textures` are read in the program's order.",
        fields: &[
            Field::U32("surface"),
            Field::U32("colorSpace"),
            Field::U32("premultiply"),
            Field::U32("program"),
            Field::U32("width"),
            Field::U32("height"),
            Field::U32("frame"),
            Field::U32("values"),
            Field::U32("textureCount"),
            Field::List {
                name: "textures",
                count: "textureCount",
            },
        ],
    },
    Op {
        name: "dispatch",
        code: DISPATCH,
        doc: "Runs compute `program` over `groupsX` by `groupsY` workgroups, its `storage` textures written and `textures` read, in the program's order. `frame` and `values` are as for `draw`.",
        fields: &[
            Field::U32("program"),
            Field::U32("groupsX"),
            Field::U32("groupsY"),
            Field::U32("frame"),
            Field::U32("values"),
            Field::U32("storageCount"),
            Field::U32("textureCount"),
            Field::List {
                name: "storage",
                count: "storageCount",
            },
            Field::List {
                name: "textures",
                count: "textureCount",
            },
        ],
    },
    Op {
        name: "createBuffer",
        code: CREATE_BUFFER,
        doc: "Makes storage buffer `buffer`, `size` bytes long. Buffer ids are from the textures' numbering, and `freeTexture` destroys a buffer too.",
        fields: &[Field::U32("buffer"), Field::U32("size")],
    },
    Op {
        name: "fillBuffer",
        code: FILL_BUFFER,
        doc: "Sets every four-byte word of `buffer` to `value`, after the commands before it and before those after. `buffer` can be a texture, with a `value` of 0: its first level is cleared to transparent black.",
        fields: &[Field::U32("buffer"), Field::U32("value")],
    },
    Op {
        name: "bindBuffers",
        code: BIND_BUFFERS,
        doc: "The storage buffers of the `draw` or `dispatch` that follows, in the program's order.",
        fields: &[
            Field::U32("count"),
            Field::List {
                name: "buffers",
                count: "count",
            },
        ],
    },
    Op {
        name: "copyBuffer",
        code: COPY_BUFFER,
        doc: "Copies the first `size` bytes of buffer `source` into buffer `target`, after the commands before it and before those after.",
        fields: &[
            Field::U32("source"),
            Field::U32("target"),
            Field::U32("size"),
        ],
    },
    Op {
        name: "generateMips",
        code: GENERATE_MIPS,
        doc: "Fills the mip levels after the first of `texture`, each from the one before.",
        fields: &[Field::U32("texture")],
    },
    Op {
        name: "present",
        code: PRESENT,
        doc: "Draws `source` into `target` (a texture id, or a surface by index, per `targetKind`), encoded for `colorSpace` (an index into COLOUR_SPACES), premultiplied when `premultiply` is 1.",
        fields: &[
            Field::U32("source"),
            Field::U32("target"),
            Field::U32("targetKind"),
            Field::U32("colorSpace"),
            Field::U32("premultiply"),
        ],
    },
    Op {
        name: "writeArray",
        code: WRITE_ARRAY,
        doc: "Writes the `length` bytes at `offset` as one row of `width` r32float texels of `texture`, a block array for this frame. The backend makes the texture when it hasn't got it.",
        fields: &[
            Field::U32("texture"),
            Field::U32("width"),
            Field::U32("offset"),
            Field::U32("length"),
        ],
    },
    Op {
        name: "writeBuffer",
        code: WRITE_BUFFER,
        doc: "Writes the `length` bytes at `offset` over the start of buffer `buffer`, the points of a tracked person this frame.",
        fields: &[
            Field::U32("buffer"),
            Field::U32("offset"),
            Field::U32("length"),
        ],
    },
    Op {
        name: "requestMedia",
        code: REQUEST_MEDIA,
        doc: "Shows media `asset` in `texture`. For a video (MEDIA_VIDEO), `time` is the video's seconds to show, NaN for nothing (transparent). MEDIA_WAIT asks the backend to have the frame decoded before the commands after it run; without it, the last decoded frame stands in until the new one is ready.",
        fields: &[
            Field::U32("texture"),
            Field::U32("asset"),
            Field::U32("flags"),
            Field::F32("time"),
        ],
    },
];

/// Where the reader's enumerations come from: the formats, in the order of
/// `player_plan::Format::ALL`, and the colour spaces, in `COLOUR_*` order.
pub const COLOUR_SPACES: &[&str] = &["srgb", "display-p3"];

/// Appends commands to a word buffer.
pub struct Writer<'a> {
    pub words: &'a mut Vec<u32>,
}

impl Writer<'_> {
    /// Appends a command: `op`, then `fields` as they are given.
    pub fn push(&mut self, op: u32, fields: &[u32]) {
        self.words.push(op);
        self.words.push(2 + fields.len() as u32);
        self.words.extend_from_slice(fields);
    }

    /// Appends a command as `push` does, its fields built word by word.
    pub fn begin(&mut self, op: u32) -> usize {
        let at = self.words.len();
        self.words.push(op);
        self.words.push(0);
        at
    }

    pub fn end(&mut self, at: usize) {
        let length = (self.words.len() - at) as u32;
        self.words[at + 1] = length;
    }
}

/// The payload of a `DRAW`: the lists are appended after the fixed fields.
pub fn draw_fields(
    program: u32,
    (width, height): (u32, u32),
    frame: u32,
    values: u32,
    targets: &[u32],
    textures: &[u32],
    out: &mut Vec<u32>,
) {
    out.clear();
    out.extend_from_slice(&[
        program,
        width,
        height,
        frame,
        values,
        targets.len() as u32,
        textures.len() as u32,
    ]);
    out.extend_from_slice(targets);
    out.extend_from_slice(textures);
}

/// The names of the formats, in the order of `player_plan::Format::ALL`.
pub const FORMAT_NAMES: [&str; 13] = [
    "rgba16float",
    "rg16float",
    "r16float",
    "rgba32float",
    "rg32float",
    "r32float",
    "rgba8unorm",
    "rgba32uint",
    "rg32uint",
    "r32uint",
    "rgba32sint",
    "rg32sint",
    "r32sint",
];
