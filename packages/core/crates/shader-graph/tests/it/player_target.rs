//! A player's target texture is created in the format the player is set to, forks included:
//! the editor draws each compiled plan through a fork, so a fork that dropped the format would
//! draw programs compiled for one format into textures of another.

use std::fs;
use std::path::Path;

use player_core::commands::CREATE_TEXTURE;
use player_core::player::{ColourSpace, FrameInputs, Player};
use player_plan::Format;
use shader_graph::codegen::to_player_plan;
use shader_graph::graph::{GraphModel, GraphProject};

#[test]
fn forks_create_their_target_in_the_format_they_were_set_to() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../fixtures/gpu/format-rgba32float/project.json");
    let json = fs::read_to_string(&path).expect("the fixture");
    let project = GraphProject::from_json(&json).expect("the project loads");
    let plan = GraphModel::new(project).generate().expect("the plan").plan;
    let (player_plan, program) = to_player_plan(&plan).expect("the player plan");
    let mut player = Player::load(player_plan, program).expect("the player loads");
    player.set_canvas(4, 4);
    player.set_target_format(Format::Rgba32Float);

    let mut fork = player.fork();
    assert_eq!(fork.target_format(), Format::Rgba32Float);
    fork.set_canvas(4, 4);
    fork.frame(
        FrameInputs {
            time: 0.0,
            delta: 0.0,
            frame: 0.0,
        },
        ColourSpace::Srgb,
        None,
        false,
    )
    .expect("the frame records");

    let target = fork.target().expect("the frame has a target");
    let words = fork.commands();
    let mut at = 0;
    let mut found = None;
    while at + 1 < words.len() {
        let length = words[at + 1] as usize;
        if words[at] == CREATE_TEXTURE && words[at + 2] == target {
            found = Some(words[at + 5]);
        }
        at += length;
    }
    assert_eq!(found, Some(Format::Rgba32Float.code()));
}

/// The `createTexture` commands of the last frame: texture, width, height, format, levels, copy source.
fn creates(player: &Player) -> Vec<[u32; 6]> {
    let words = player.commands();
    let mut found = Vec::new();
    let mut at = 0;
    while at + 1 < words.len() {
        let length = words[at + 1] as usize;
        if words[at] == CREATE_TEXTURE {
            found.push([
                words[at + 2],
                words[at + 3],
                words[at + 4],
                words[at + 5],
                words[at + 6],
                words[at + 7],
            ]);
        }
        at += length;
    }
    found
}

#[test]
fn a_lost_context_recreates_every_texture_as_it_was_made() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../fixtures/gpu/format-rgba32float/project.json");
    let json = fs::read_to_string(&path).expect("the fixture");
    let project = GraphProject::from_json(&json).expect("the project loads");
    let plan = GraphModel::new(project).generate().expect("the plan").plan;
    let (player_plan, program) = to_player_plan(&plan).expect("the player plan");
    let mut player = Player::load(player_plan, program).expect("the player loads");
    player.set_canvas(4, 4);
    let inputs = FrameInputs {
        time: 0.0,
        delta: 0.0,
        frame: 0.0,
    };
    player
        .frame(inputs, ColourSpace::Srgb, None, false)
        .expect("the frame records");
    let first = creates(&player);
    assert!(
        first.iter().any(|c| c[5] == 1),
        "the target is made readable"
    );

    player.lost();
    player
        .frame(inputs, ColourSpace::Srgb, None, false)
        .expect("the frame records");
    let mut again = creates(&player);
    again.sort_unstable();
    let mut first = first;
    first.sort_unstable();
    assert_eq!(again, first);
}
