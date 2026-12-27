//! Lists the textures and buffers a plan holds at a canvas size, from the command list
//! alone (no GPU is touched): the bytes of each, the first step that writes it and the last
//! that reads it, and why it's kept. Run by hand:
//!
//! ```text
//! MEMORY_PROJECTS="fixtures/perf/demo.json@3840x2160,fixtures/gpu/feature-robust-2048/project.json@2048x2048" \
//!   cargo test -p shader-graph --test it gpu_memory:: -- --ignored --nocapture
//! ```

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use player_core::commands::{
    BIND_BUFFERS, COPY_BUFFER, CREATE_BUFFER, CREATE_TEXTURE, DISPATCH, DRAW, DRAW_SURFACE,
    FILL_BUFFER, FREE_TEXTURE, GENERATE_MIPS, REQUEST_MEDIA,
};
use player_core::player::{ColourSpace, FrameInputs, MediaInfo, Player};
use player_plan::Format;
use shader_graph::codegen::to_player_plan;
use shader_graph::graph::{GraphModel, GraphProject};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

/// Bytes a texel of `format` takes.
fn texel(format: Format) -> u64 {
    match format {
        Format::Rgba32Float | Format::Rgba32Uint | Format::Rgba32Sint => 16,
        Format::Rgba16Float | Format::Rg32Float | Format::Rg32Uint | Format::Rg32Sint => 8,
        Format::R16Float => 2,
        _ => 4,
    }
}

#[derive(Clone, Debug, Default)]
struct Item {
    buffer: bool,
    width: u32,
    height: u32,
    format: u32,
    levels: u32,
    copy_source: bool,
    /// The frame it was made in.
    made: usize,
    /// The first step that writes it, and the last that reads it, in the frame looked at.
    first_write: Option<usize>,
    last_read: Option<usize>,
    /// Read before any write of the frame: it holds what an earlier frame left.
    read_first: bool,
}

impl Item {
    fn bytes(&self) -> u64 {
        if self.buffer {
            return u64::from(self.width);
        }
        let format = Format::ALL[self.format as usize];
        (0..self.levels.max(1))
            .map(|level| {
                u64::from((self.width >> level).max(1))
                    * u64::from((self.height >> level).max(1))
                    * texel(format)
            })
            .sum()
    }
}

/// Width, height, format, levels and whether it's a buffer: what a texture is made of.
type Spec = (u32, u32, u32, u32, bool);

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn report(path: &str, canvas: (u32, u32), frames: usize) -> String {
    let json = fs::read_to_string(repo_root().join(path)).expect("the project is there");
    let plan = GraphModel::new(GraphProject::from_json(&json).expect("the project loads"))
        .generate()
        .expect("the project generates")
        .plan;
    let (plan, program) = to_player_plan(&plan).expect("the plan reads");
    let uniforms = plan.uniforms.clone();
    let mut player = Player::load(plan, program).expect("the player loads");
    player.set_canvas(canvas.0, canvas.1);
    // Every image and video as large as the canvas, so the plan is as large as it gets.
    for asset in 0..player.asset_names().len() {
        player.set_media(
            asset as u32,
            MediaInfo {
                width: canvas.0,
                height: canvas.1,
                duration: 0.0,
            },
        );
    }
    let mut out = String::new();
    let mut live: HashMap<u32, Item> = HashMap::new();
    let mut cold = 0;
    let mut steps = 0;
    for frame in 0..frames {
        let inputs = FrameInputs {
            time: frame as f64 / 60.0,
            delta: 1.0 / 60.0,
            frame: frame as f64,
        };
        player
            .frame(inputs, ColourSpace::Srgb, None, false)
            .expect("the frame is recorded");
        let words = player.commands().to_vec();
        let mut at = 0;
        let mut step = 0;
        let mut bound: Vec<u32> = Vec::new();
        let mut filled: Vec<u32> = Vec::new();
        let mut freed = Vec::new();
        while at + 1 < words.len() {
            let (op, length) = (words[at], words[at + 1] as usize);
            let f = &words[at + 2..at + length];
            let mut reads: Vec<u32> = Vec::new();
            let mut writes: Vec<u32> = Vec::new();
            match op {
                CREATE_TEXTURE => {
                    live.insert(
                        f[0],
                        Item {
                            width: f[1],
                            height: f[2],
                            format: f[3],
                            levels: f[4],
                            copy_source: f[5] == 1,
                            made: frame,
                            ..Item::default()
                        },
                    );
                }
                CREATE_BUFFER => {
                    live.insert(
                        f[0],
                        Item {
                            buffer: true,
                            width: f[1],
                            height: 1,
                            made: frame,
                            ..Item::default()
                        },
                    );
                }
                FREE_TEXTURE => freed.push(f[0]),
                FILL_BUFFER => filled.push(f[0]),
                BIND_BUFFERS => bound = f[1..1 + f[0] as usize].to_vec(),
                DRAW => {
                    let (targets, textures) = (f[5] as usize, f[6] as usize);
                    writes.extend(&f[7..7 + targets]);
                    reads.extend(&f[7 + targets..7 + targets + textures]);
                }
                DRAW_SURFACE => reads.extend(&f[9..9 + f[8] as usize]),
                DISPATCH => {
                    let (storage, textures) = (f[5] as usize, f[6] as usize);
                    writes.extend(&f[7..7 + storage]);
                    reads.extend(&f[7 + storage..7 + storage + textures]);
                }
                COPY_BUFFER => {
                    reads.push(f[0]);
                    writes.push(f[1]);
                }
                GENERATE_MIPS | REQUEST_MEDIA => {}
                _ => {}
            }
            if frame > 0 && matches!(op, DRAW | DISPATCH | COPY_BUFFER) {
                bound.clear();
                filled.clear();
            } else if matches!(op, DRAW | DISPATCH | COPY_BUFFER) {
                // The buffers a pass binds are read and written by it.
                for id in bound.drain(..).chain(filled.drain(..)) {
                    writes.push(id);
                }
                for &id in &writes {
                    if let Some(item) = live.get_mut(&id) {
                        item.first_write.get_or_insert(step);
                    }
                }
                for id in reads {
                    if let Some(item) = live.get_mut(&id) {
                        if item.first_write.is_none() {
                            item.read_first = true;
                        }
                        item.last_read = Some(step);
                    }
                }
                for id in writes {
                    if let Some(item) = live.get_mut(&id) {
                        item.first_write.get_or_insert(step);
                    }
                }
                step += 1;
            }
            at += length;
        }
        let total: u64 = live.values().map(Item::bytes).sum();
        if frame == 0 {
            cold = total;
            steps = step;
        }
        if frame + 1 < frames {
            for id in freed {
                live.remove(&id);
            }
            continue;
        }
        // What the last frame holds at its end, with the steps of the first, which draws everything.
        let target = player.target();
        let mut ids: Vec<u32> = live.keys().copied().collect();
        ids.sort_unstable();
        let _ = writeln!(
            out,
            "\n== {path} at {}x{}: {steps} steps, cold frame {:.1} MiB, frame {frame} holds {:.1} MiB",
            canvas.0,
            canvas.1,
            mib(cold),
            mib(total)
        );
        let _ = writeln!(
            out,
            "id    kind   size           format  lv  MiB      writes  reads   made  why"
        );
        let mut by_why: Vec<(String, u64, usize)> = Vec::new();
        let mut candidates: Vec<(usize, usize, Spec, u64)> = Vec::new();
        for id in ids {
            let item = &live[&id];
            let why = if Some(id) == target {
                "target (preview, export)"
            } else if item.copy_source {
                "read back"
            } else if item.first_write.is_none() && item.last_read.is_none() {
                "never used (cache never filled, or dead)"
            } else if item.read_first {
                "across frames (history, state, or a cache read first)"
            } else {
                "kept between frames (pass cache)"
            };
            let _ = writeln!(
                out,
                "{id:<5} {:<6} {:>5}x{:<8} {:<7} {:<3} {:<8.2} {:<7} {:<7} {:<5} {why}",
                if item.buffer { "buffer" } else { "tex" },
                item.width,
                item.height,
                if item.buffer {
                    "-".to_owned()
                } else {
                    format!("{:?}", Format::ALL[item.format as usize])
                },
                item.levels,
                mib(item.bytes()),
                item.first_write.map_or("-".into(), |s| s.to_string()),
                item.last_read.map_or("-".into(), |s| s.to_string()),
                item.made,
            );
            match by_why.iter_mut().find(|(w, _, _)| w == why) {
                Some(entry) => {
                    entry.1 += item.bytes();
                    entry.2 += 1;
                }
                None => by_why.push((why.to_owned(), item.bytes(), 1)),
            }
            if let (Some(w), Some(r)) = (item.first_write, item.last_read)
                && why.starts_with("kept between")
                && !item.read_first
            {
                candidates.push((
                    w,
                    r,
                    (
                        item.width,
                        item.height,
                        item.format,
                        item.levels,
                        item.buffer,
                    ),
                    item.bytes(),
                ));
            }
        }
        for (why, bytes, count) in &by_why {
            let _ = writeln!(out, "  {count:>3} x {why}: {:.1} MiB", mib(*bytes));
        }
        // Lifetimes that don't overlap in the frame, by what they're made of: what one texture
        // could hold in turn, if nothing had to be kept for the passes a frame skips.
        candidates.sort_by_key(|c| (c.2, c.0));
        let (mut saved, mut pairs) = (0, 0);
        let mut ends: Vec<(Spec, usize)> = Vec::new();
        for (w, r, spec, bytes) in &candidates {
            match ends.iter_mut().find(|(s, end)| s == spec && *end < *w) {
                Some((_, end)) => {
                    *end = *r;
                    saved += bytes;
                    pairs += 1;
                }
                None => ends.push((*spec, *r)),
            }
        }
        let _ = writeln!(
            out,
            "  by lifetime alone, {pairs} pass caches could take another's texture: {:.1} MiB",
            mib(saved)
        );
    }
    // The passes drawn when one uniform is edited at a time, the playhead held.
    let draws = |player: &Player| {
        let words = player.commands();
        let (mut at, mut n) = (0, 0);
        while at + 1 < words.len() {
            n += usize::from(matches!(words[at], DRAW | DISPATCH | COPY_BUFFER));
            at += words[at + 1] as usize;
        }
        n
    };
    let held = FrameInputs {
        time: (frames - 1) as f64 / 60.0,
        delta: 1.0 / 60.0,
        frame: (frames - 1) as f64,
    };
    let (mut total, mut count) = (0, 0);
    let only = std::env::var("MEMORY_ONLY").unwrap_or_default();
    for (name, value) in uniforms.iter().filter(|(n, _)| n.contains(&only)).take(40) {
        let edited = vec![value.first().copied().unwrap_or(0.0) + 1.0; value.len().max(1)];
        player.update_uniforms(vec![(name.clone(), edited)]);
        player
            .frame(held, ColourSpace::Srgb, None, false)
            .expect("the edit is recorded");
        total += draws(&player);
        if std::env::var_os("MEMORY_VERBOSE").is_some() {
            let _ = writeln!(out, "  edit {name}: {}", draws(&player));
            if name.contains("scale") {
                let _ = writeln!(
                    out,
                    "{}",
                    player_core::generate::format_commands(player.commands())
                );
            }
        }
        count += 1;
        player.update_uniforms(vec![(name.clone(), value.clone())]);
        player
            .frame(held, ColourSpace::Srgb, None, false)
            .expect("the edit is undone");
    }
    if count > 0 {
        let _ = writeln!(
            out,
            "  edits: {count} uniforms edited one at a time, {:.2} passes drawn per edit",
            total as f64 / count as f64
        );
    }
    out
}

#[test]
#[ignore = "a tool: set MEMORY_PROJECTS"]
fn memory_report() {
    let list = std::env::var("MEMORY_PROJECTS").unwrap_or_default();
    for entry in list.split(',').filter(|e| !e.is_empty()) {
        let (path, size) = entry.split_once('@').expect("path@WxH");
        let (w, h) = size.split_once('x').expect("WxH");
        let canvas = (w.parse().expect("width"), h.parse().expect("height"));
        println!("{}", report(path, canvas, 3));
    }
}
