//! Which of a frame's draws have to run. Each texture and buffer has a signature of what it
//! holds: a hash of the program that wrote it, everything the draw was given and the signatures
//! of what it read. A draw whose results are already held, or are read by nothing, is left out.
//!
//! Skipping relies on a draw replacing what it writes: drawing it again with the same inputs
//! leaves every texel and element as it was.

use crate::commands::COPY_BUFFER;
use crate::player::{COMPUTE, DrawRec, Spec};

const MULTIPLIERS: [u64; 2] = [0x9E37_79B9_7F4A_7C15, 0xD6E8_FEB8_6659_FD93];

/// Takes `word` into the signature `hash`. A bijection of either one, so signatures that
/// differ in one word differ.
pub(crate) fn mix(hash: u64, word: u64) -> u64 {
    let x = (hash ^ word).wrapping_mul(MULTIPLIERS[0]);
    let x = (x ^ (x >> 32)).wrapping_mul(MULTIPLIERS[1]);
    x ^ (x >> 29)
}

/// Takes `bytes` and their length into the signature `hash`, sixteen at a time.
pub(crate) fn mix_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    let pair = |hash, chunk: &[u8; 16]| {
        let (a, b) = chunk.split_at(8);
        let word = |bytes: &[u8]| u64::from_le_bytes(bytes.try_into().unwrap_or_default());
        mix(hash, word(a).wrapping_mul(MULTIPLIERS[1]) ^ word(b))
    };
    let (chunks, rest) = bytes.as_chunks::<16>();
    for chunk in chunks {
        hash = pair(hash, chunk);
    }
    if !rest.is_empty() {
        let mut last = [0; 16];
        last[..rest.len()].copy_from_slice(rest);
        hash = pair(hash, &last);
    }
    mix(hash, bytes.len() as u64)
}

/// The signature of a texture or buffer just made, which holds zeros.
fn fresh(spec: Spec) -> u64 {
    let size = u64::from(spec.width) << 32 | u64::from(spec.height);
    let kind = u64::from(spec.format.code()) << 32 | u64::from(spec.levels);
    mix(mix(1, size), kind)
}

/// Read earlier in the frame than it's written, or kept for later frames.
const KEPT: u8 = 1;
/// Written by a draw of this frame.
const WRITTEN: u8 = 2;
/// Holds what the frame would leave in it, so its last write needn't run.
const HELD: u8 = 4;
/// Read by a draw that runs, before the next write.
const WANTED: u8 = 8;

#[derive(Clone, Copy)]
struct Output {
    id: u32,
    signature: u64,
    last: bool,
}

#[derive(Default)]
pub(crate) struct Reuse {
    /// By texture and buffer id: what it holds.
    content: Vec<u64>,
    /// By id: the signature it was made with.
    made: Vec<u64>,
    /// By id: what it would hold now if every draw so far in the frame had run.
    logical: Vec<u64>,
    /// By id: the frame's flags.
    flags: Vec<u8>,
    /// What each draw writes, and reads, as ranges into `outputs` and `inputs`.
    ranges: Vec<[u32; 4]>,
    outputs: Vec<Output>,
    inputs: Vec<u32>,
    run: Vec<bool>,
}

impl Reuse {
    fn grow(&mut self, ids: usize) {
        if self.content.len() < ids {
            self.content.resize(ids, 0);
            self.made.resize(ids, 0);
        }
    }

    /// Texture or buffer `id` was made, as `spec`.
    pub(crate) fn made(&mut self, id: u32, spec: Spec) {
        self.grow(id as usize + 1);
        self.made[id as usize] = fresh(spec);
        self.content[id as usize] = self.made[id as usize];
    }

    /// Texture `id` was given something from outside the draws, which `signature` names.
    pub(crate) fn given(&mut self, id: u32, signature: u64) {
        self.grow(id as usize + 1);
        self.content[id as usize] = signature;
    }

    /// Forgets what everything holds.
    pub(crate) fn forget(&mut self) {
        self.content.fill(0);
    }

    /// Forgets what `id` holds, so the draws that write it run.
    pub(crate) fn forget_one(&mut self, id: u32) {
        if let Some(content) = self.content.get_mut(id as usize) {
            *content = 0;
        }
    }

    /// Whether draw `index` of the last `decide` runs.
    pub(crate) fn runs(&self, index: usize) -> bool {
        self.run.get(index).is_none_or(|&run| run)
    }

    /// Whether `id` held its result of the last decided frame before the frame started.
    pub(crate) fn held(&self, id: u32) -> bool {
        self.flags.get(id as usize).is_some_and(|f| f & HELD != 0)
    }

    /// What `id` holds once the last decided frame's draws have run, had they all.
    pub(crate) fn result(&self, id: u32) -> u64 {
        self.logical.get(id as usize).copied().unwrap_or(0)
    }

    /// Whether the last write to `id` in the last decided frame runs.
    pub(crate) fn rewritten(&self, id: u32) -> bool {
        self.ranges.iter().zip(&self.run).any(|(range, &run)| {
            run && self.outputs[range[0] as usize..range[1] as usize]
                .iter()
                .any(|o| o.id == id && o.last)
        })
    }

    /// Decides which of `draws` run, then records what everything holds once they have.
    /// `kept` are the ids whose results are read after the frame; `uniforms` are each
    /// program's uniform block's signature.
    pub(crate) fn decide(
        &mut self,
        draws: &[DrawRec],
        draw_ids: &[u32],
        data: &[u8],
        uniforms: &[u64],
        kept: impl Iterator<Item = u32>,
    ) {
        self.logical.clear();
        self.logical.extend_from_slice(&self.content);
        self.flags.clear();
        self.flags.resize(self.content.len(), 0);
        for id in kept {
            self.flags[id as usize] |= KEPT;
        }
        self.forward(draws, draw_ids, data, uniforms);
        self.backward(draws);
        for (range, &run) in self.ranges.iter().zip(&self.run) {
            if !run {
                continue;
            }
            for output in &self.outputs[range[0] as usize..range[1] as usize] {
                self.content[output.id as usize] = output.signature;
            }
        }
    }

    /// Signs every draw's outputs, in order.
    fn forward(&mut self, draws: &[DrawRec], draw_ids: &[u32], data: &[u8], uniforms: &[u64]) {
        self.ranges.clear();
        self.outputs.clear();
        self.inputs.clear();
        for draw in draws {
            let start = (self.outputs.len() as u32, self.inputs.len() as u32);
            let mut hash = mix(
                u64::from(draw.op) << 32 | u64::from(draw.program),
                u64::from(draw.dims.0) << 32 | u64::from(draw.dims.1),
            );
            if COMPUTE && draw.op == COPY_BUFFER {
                let [target, source] = [draw_ids[draw.buffers.0], draw_ids[draw.buffers.0 + 1]];
                for &size in &draw_ids[draw.buffers.0 + 2..draw.buffers.1] {
                    hash = mix(hash, u64::from(size));
                }
                if source != 0 {
                    hash = self.read(hash, source);
                }
                self.write(hash, target);
            } else {
                hash = mix(hash, uniforms[draw.program as usize]);
                // The blocks' bytes, not the padding between them: the same at every alignment.
                hash = mix_bytes(hash, &data[draw.frame_at..draw.frame_at + draw.frame_size]);
                hash = mix_bytes(
                    hash,
                    &data[draw.values_at..draw.values_at + draw.values_size],
                );
                for &id in &draw_ids[draw.textures.0..draw.textures.1] {
                    hash = self.read(hash, id);
                }
                // The buffers a draw writes are filled first; it reads the others.
                let fills = &draw_ids[draw.fills.0..draw.fills.1];
                let written = |id: u32| fills.as_chunks::<2>().0.iter().any(|f| f[0] == id);
                let buffers = &draw_ids[draw.buffers.0..draw.buffers.1];
                if COMPUTE {
                    for &id in buffers {
                        if !written(id) {
                            hash = self.read(hash, id);
                        }
                    }
                }
                for &id in &draw_ids[draw.targets.0..draw.targets.1] {
                    self.write(hash, id);
                }
                if COMPUTE {
                    for &id in buffers {
                        if written(id) {
                            self.write(hash, id);
                        }
                    }
                }
            }
            self.ranges.push([
                start.0,
                self.outputs.len() as u32,
                start.1,
                self.inputs.len() as u32,
            ]);
        }
    }

    /// Takes what `id` holds into a draw's signature.
    fn read(&mut self, hash: u64, id: u32) -> u64 {
        self.inputs.push(id);
        let flags = &mut self.flags[id as usize];
        if *flags & WRITTEN == 0 {
            *flags |= KEPT;
        }
        mix(hash, self.logical[id as usize])
    }

    /// Signs `id` as written by the draw signed `hash`.
    fn write(&mut self, hash: u64, id: u32) {
        let index = id as usize;
        // Which of the draw's outputs it is, with what it's made of.
        let slot = self.outputs.len() as u64 - self.ranges.last().map_or(0, |r| u64::from(r[1]));
        let signature = mix(hash, self.made[index].wrapping_add(slot));
        self.logical[index] = signature;
        self.flags[index] |= WRITTEN;
        self.outputs.push(Output {
            id,
            signature,
            last: false,
        });
    }

    /// Runs the draws whose results something reads and nothing holds, back from the frame's end.
    fn backward(&mut self, draws: &[DrawRec]) {
        // The last write of each id: flagged by walking back and unflagging `WRITTEN`.
        for output in self.outputs.iter_mut().rev() {
            let flags = &mut self.flags[output.id as usize];
            output.last = *flags & WRITTEN != 0;
            *flags &= !WRITTEN;
            if output.last && self.content[output.id as usize] == output.signature {
                *flags |= HELD;
            }
        }
        self.run.clear();
        self.run.resize(draws.len(), false);
        loop {
            for flags in &mut self.flags {
                *flags &= !WANTED;
                if *flags & KEPT != 0 {
                    *flags |= WANTED;
                }
            }
            // A draw that writes over a held result before its last write means that result
            // has to be drawn again: decide once more without holding it.
            let mut overwritten = false;
            for index in (0..draws.len()).rev() {
                let [from, to, read_from, read_to] = self.ranges[index].map(|v| v as usize);
                let outputs = &self.outputs[from..to];
                let run = draws[index].keep
                    || outputs.iter().any(|o| {
                        let flags = self.flags[o.id as usize];
                        flags & WANTED != 0 && !(o.last && flags & HELD != 0)
                    });
                self.run[index] = run;
                for output in outputs {
                    let flags = &mut self.flags[output.id as usize];
                    *flags &= !WANTED;
                    if run && !output.last && *flags & HELD != 0 {
                        *flags &= !HELD;
                        overwritten = true;
                    }
                }
                if run {
                    for &id in &self.inputs[read_from..read_to] {
                        self.flags[id as usize] |= WANTED;
                    }
                }
            }
            if !overwritten {
                return;
            }
        }
    }
}
