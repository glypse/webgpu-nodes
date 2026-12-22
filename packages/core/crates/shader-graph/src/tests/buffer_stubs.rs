//! A compute zone that writes buffers and passes that read them, stood in for
//! the nodes that will.

use std::cell::RefCell;

use crate::codegen::{BufferAccess, BufferBinding, ComputeBuffer};
use crate::passes::{BufferSource, FrameArg, SimulationRef};
use crate::types::BufferElement;

/// A buffer `zone` (at the root) writes, which `node`'s output gives to links.
#[derive(Clone)]
pub(crate) struct Stub {
    pub zone: String,
    pub node: String,
    pub element: BufferElement,
    pub length: FrameArg,
    pub access: BufferAccess,
}

#[derive(Default)]
struct Stubs {
    buffers: Vec<Stub>,
    /// Sockets the canvas pass reads a buffer through.
    canvas: Vec<(String, String)>,
    /// Sockets of the zone's own nodes its dispatch reads a buffer through.
    own: Vec<(String, String)>,
}

thread_local! {
    static STUBS: RefCell<Stubs> = RefCell::default();
}

/// Stands `buffers` in while `run` runs, read through the sockets `canvas`
/// by the canvas pass and `own` by the buffers' own dispatch.
pub(crate) fn with<T>(
    buffers: Vec<Stub>,
    canvas: &[(&str, &str)],
    own: &[(&str, &str)],
    run: impl FnOnce() -> T,
) -> T {
    let sockets = |list: &[(&str, &str)]| {
        list.iter()
            .map(|(n, i)| ((*n).to_owned(), (*i).to_owned()))
            .collect()
    };
    STUBS.set(Stubs {
        buffers,
        canvas: sockets(canvas),
        own: sockets(own),
    });
    let result = run();
    STUBS.set(Stubs::default());
    result
}

fn source(stub: &Stub, path: &[String]) -> BufferSource {
    let zone = SimulationRef {
        path: path.to_vec(),
        zone: stub.zone.clone(),
    };
    BufferSource::Compute {
        id: BufferSource::compute_id(&zone, &stub.node),
        zone,
        element: stub.element,
        length: stub.length.clone(),
    }
}

pub(crate) fn made_by(path: &[String], node: &str, _handle: &str) -> Option<BufferSource> {
    STUBS.with_borrow(|s| {
        s.buffers
            .iter()
            .find(|b| b.node == node)
            .map(|b| source(b, path))
    })
}

pub(crate) fn written(zone: &SimulationRef) -> Vec<ComputeBuffer> {
    STUBS.with_borrow(|s| {
        s.buffers
            .iter()
            .filter(|b| b.zone == zone.zone)
            .map(|b| ComputeBuffer {
                source: source(b, &zone.path),
                access: b.access,
            })
            .collect()
    })
}

pub(crate) fn canvas_reads() -> Vec<(String, String)> {
    STUBS.with_borrow(|s| s.canvas.clone())
}

pub(crate) fn own_reads(zone: &str) -> Vec<(String, String)> {
    STUBS.with_borrow(|s| {
        if s.buffers.iter().any(|b| b.zone == zone) {
            s.own.clone()
        } else {
            Vec::new()
        }
    })
}

/// The statements a dispatch writes its stood-in buffers with.
pub(crate) fn writes(buffers: &[BufferBinding]) -> String {
    let mut body = String::new();
    for buffer in buffers {
        let BufferAccess::Write { atomic, .. } = buffer.access else {
            continue;
        };
        let (name, ty) = (&buffer.name, buffer.source.element().ty().wgsl_name());
        body.push_str(&if atomic {
            format!("\tatomicAdd(&{name}[lindex], {ty}(1));\n")
        } else {
            format!("\t{name}[lindex] = {ty}(1);\n")
        });
    }
    body
}
