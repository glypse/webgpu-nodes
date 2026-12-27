//! A group's type queries answer from a model brought up to date a node or a link at a
//! time. Each answer must be the one a model made from nothing gives: the builder checks
//! that itself when `verify_types_from_nothing` is on, and panics otherwise.

use group_builder::{
    ErrorKind, GroupBuilder, Input, Operand, Ref, RepeatItem, verify_types_from_nothing,
};
use shader_graph::types::WgslType;
use shader_graph::zones::ZoneKind;

/// A small deterministic generator, so a failing sequence can be replayed from its seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const TYPES: [WgslType; 4] = [
    WgslType::F32,
    WgslType::Vec2f,
    WgslType::Vec3f,
    WgslType::I32,
];
const BINARY: [&str; 5] = ["add", "mul", "sub", "min", "max"];

fn no_groups(id: &str) -> Result<group_builder::ResolvedGroup, ErrorKind> {
    Err(ErrorKind::NoGroup(id.to_owned()))
}

fn random_group(seed: u64, steps: usize) {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let resolver = &no_groups;
    let g = GroupBuilder::new("test-incremental", resolver);
    let variable = g.type_variable("t", "T", &[WgslType::F32, WgslType::Vec3f]);
    let mut pool: Vec<Ref> = vec![g.input("seed", Input::new(&variable))];
    let mut inputs = 0;
    for step in 0..steps {
        let pick = |rng: &mut Rng, pool: &[Ref]| pool[rng.below(pool.len())];
        match rng.below(11) {
            0 => {
                inputs += 1;
                let ty = TYPES[rng.below(TYPES.len())];
                pool.push(g.input(&format!("in{inputs}"), ty));
            }
            1 => {
                let ty = TYPES[rng.below(TYPES.len())];
                pool.push(g.constant(ty, rng.below(5) as f64).first());
            }
            2..=5 => {
                let name = BINARY[rng.below(BINARY.len())];
                let (a, b) = (pick(&mut rng, &pool), pick(&mut rng, &pool));
                pool.push(g.op(name, (a, b)).first());
            }
            6 => {
                let ty = TYPES[rng.below(TYPES.len())];
                let outside = pick(&mut rng, &pool);
                let total = g.repeat(2, vec![RepeatItem::new("Sum", ty, 0.0)], |body| {
                    let state = body.state("Sum");
                    let _ = g.type_of(state);
                    let sum = g.op("add", (state, outside)).first();
                    let _ = g.type_of(sum);
                    body.set("Sum", sum);
                    let _ = g.type_of(state);
                    let _ = g.type_of(sum);
                });
                pool.push(total.get("Sum"));
            }
            8 => {
                // An item one at a time, as group text adds them, asking after each.
                let mut open = g.open_zone(ZoneKind::Repeat, Some(Operand::from(2)), Vec::new());
                let mut states = Vec::new();
                for item in 0..1 + rng.below(3) {
                    let ty = TYPES[rng.below(TYPES.len())];
                    let initial = pick(&mut rng, &pool);
                    let label = format!("Item{item}");
                    let state = g.zone_item(&mut open, RepeatItem::new(label.clone(), ty, initial));
                    let _ = g.type_of(state);
                    states.push((label, state));
                }
                let mut next = Vec::new();
                for (label, state) in &states {
                    let other = pick(&mut rng, &pool);
                    let value = g.op("add", (*state, other)).first();
                    let _ = g.type_of(value);
                    next.push((label.clone(), Operand::from(value)));
                }
                let done = g.close_zone(open, next);
                for (label, _) in &states {
                    pool.push(done.get(label));
                }
            }
            7 => {
                let value = pick(&mut rng, &pool);
                g.output(&format!("out{step}"), value, WgslType::F32);
            }
            _ => {}
        }
        // Asked of the newest socket and of an older one, which later links may have changed.
        for socket in [pool[pool.len() - 1], pick(&mut rng, &pool)] {
            let _ = g.type_of(socket);
        }
    }
}

#[test]
fn incremental_types_equal_those_from_nothing_over_random_builds() {
    verify_types_from_nothing(true);
    for seed in 1..=40 {
        random_group(seed, 45);
    }
    verify_types_from_nothing(false);
}
