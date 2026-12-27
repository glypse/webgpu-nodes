//! The ELK graph in the engine's binary form (`binary_api` of the pinned `elk-layout`), which
//! the layout engine reads without parsing JSON. Positions and sizes only: the identifiers ELK
//! lets every element carry aren't used by the layout, so none is written.
//!
//! What a layout sends is a frame around that graph: the number of nodes the question asks the
//! positions of, the index in the graph of each (`NONE` for one it has none for), and the graph.
//! All words are little-endian.

use rustc_hash::FxHashMap;

const MAGIC: u32 = 0x454C_4B42;
const VERSION: u32 = 1;
const HEADER_BYTES: usize = 40;

const HAS_X: u32 = 1;
const HAS_Y: u32 = 2;
const HAS_WIDTH: u32 = 4;
const HAS_HEIGHT: u32 = 8;

/// The index of a graph's node that stands for no node: its parent, for the root; its slot, for
/// a node of the document that the graph doesn't hold.
pub const NONE: u32 = u32::MAX;

/// A run of the option records, which any number of elements may share.
#[derive(Clone, Copy)]
pub struct Options {
    start: u32,
    count: u32,
}

/// The end of an edge: a node, or one of its ports.
#[derive(Clone, Copy)]
pub struct Endpoint(u32);

impl Endpoint {
    pub fn node(index: u32) -> Self {
        Self(index << 1)
    }

    pub fn port(index: u32) -> Self {
        Self(index << 1 | 1)
    }
}

#[derive(Default)]
pub struct GraphWriter {
    nodes: Vec<u8>,
    ports: Vec<u8>,
    edges: Vec<u8>,
    endpoints: Vec<u8>,
    options: Vec<u8>,
    strings: Vec<u8>,
    interned: FxHashMap<String, u32>,
    node_count: u32,
    port_count: u32,
    edge_count: u32,
    endpoint_count: u32,
    option_count: u32,
}

fn word(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn float(out: &mut Vec<u8>, value: f64) {
    out.extend_from_slice(&value.to_le_bytes());
}

impl GraphWriter {
    fn intern(&mut self, text: &str) -> (u32, u32) {
        let len = text.len() as u32;
        if let Some(&at) = self.interned.get(text) {
            return (at, len);
        }
        let at = self.strings.len() as u32;
        self.strings.extend_from_slice(text.as_bytes());
        self.interned.insert(text.to_owned(), at);
        (at, len)
    }

    /// Records the options `(name, value)`, for any elements to take.
    pub fn options(&mut self, options: &[(&str, &str)]) -> Options {
        let start = self.option_count;
        for (name, value) in options {
            let (name_at, name_len) = self.intern(name);
            let (value_at, value_len) = self.intern(value);
            word(&mut self.options, name_at);
            word(&mut self.options, name_len);
            word(&mut self.options, value_at);
            word(&mut self.options, value_len);
            self.option_count += 1;
        }
        Options {
            start,
            count: options.len() as u32,
        }
    }

    /// A node in `parent` (none for the root, which comes first), of a size if it has one. The
    /// nodes must come in depth-first order, each after its parent. Returns its index.
    pub fn node(&mut self, parent: Option<u32>, size: Option<(f64, f64)>, options: Options) -> u32 {
        let (flags, width, height) = match size {
            Some((width, height)) => (HAS_WIDTH | HAS_HEIGHT, width, height),
            None => (0, 0.0, 0.0),
        };
        self.shape_record(
            Which::Node,
            parent.unwrap_or(NONE),
            flags,
            options,
            [0.0, 0.0, width, height],
        );
        self.node_count += 1;
        self.node_count - 1
    }

    /// A port of `owner` at `(x, y)` from its top-left corner, without size. Returns its index.
    pub fn port(&mut self, owner: u32, x: f64, y: f64, options: Options) -> u32 {
        let flags = HAS_X | HAS_Y | HAS_WIDTH | HAS_HEIGHT;
        self.shape_record(Which::Port, owner, flags, options, [x, y, 0.0, 0.0]);
        self.port_count += 1;
        self.port_count - 1
    }

    fn shape_record(
        &mut self,
        which: Which,
        owner: u32,
        flags: u32,
        options: Options,
        xywh: [f64; 4],
    ) {
        let out = match which {
            Which::Node => &mut self.nodes,
            Which::Port => &mut self.ports,
        };
        word(out, owner);
        // No identifier.
        word(out, 0);
        word(out, 0);
        word(out, flags);
        word(out, options.start);
        word(out, options.count);
        for value in xywh {
            float(out, value);
        }
    }

    /// The index the next port gets.
    pub fn next_port(&self) -> u32 {
        self.port_count
    }

    /// A link from `source` to `target`, held by the root.
    pub fn edge(&mut self, source: Endpoint, target: Endpoint) {
        let start = self.endpoint_count;
        word(&mut self.endpoints, source.0);
        word(&mut self.endpoints, target.0);
        self.endpoint_count += 2;
        for value in [0, 0, 0, start, 1, start + 1, 1, 0, 0] {
            word(&mut self.edges, value);
        }
        self.edge_count += 1;
    }

    /// The graph, framed with `slots`: for each node asked of, its index in the graph or `NONE`.
    pub fn finish(self, slots: &[u32]) -> Vec<u8> {
        let tables = self.nodes.len()
            + self.ports.len()
            + self.edges.len()
            + self.endpoints.len()
            + self.options.len();
        let strings_at = HEADER_BYTES + tables;
        let mut out = Vec::with_capacity(4 + slots.len() * 4 + strings_at + self.strings.len());
        word(&mut out, slots.len() as u32);
        for slot in slots {
            word(&mut out, *slot);
        }
        for value in [
            MAGIC,
            VERSION,
            self.node_count,
            self.port_count,
            self.edge_count,
            0,
            self.endpoint_count,
            self.option_count,
            strings_at as u32,
            self.strings.len() as u32,
        ] {
            word(&mut out, value);
        }
        for table in [
            &self.nodes,
            &self.ports,
            &self.edges,
            &self.endpoints,
            &self.options,
        ] {
            out.extend_from_slice(table);
        }
        out.extend_from_slice(&self.strings);
        out
    }
}

enum Which {
    Node,
    Port,
}
