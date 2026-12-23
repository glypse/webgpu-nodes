//! A pass of a group is drawn again only for what it computes, not for what
//! the group around it computes beside it.

use group_text::build;
use player_core::commands::{DISPATCH, DRAW};
use player_core::player::{ColourSpace, FrameInputs, Player};
use serde_json::{Value, json};
use shader_graph::codegen::to_player_plan;
use shader_graph::graph::GraphModel;

/// The repeat's tile is made by a compute pass, and `src` and what the
/// dithering reads of it by render passes; none of them depend on `pick`.
const SOURCE: &str = "group probe {
  let src = render { @format(rgba16float) out color: vec4f = vec4f(uv(), 0.5, 1) }
  let pick = select(3u, 1u, time().seconds > 1000.0)
  out result = dithering(src.color, pattern = pick)
}
";

fn apply(model: &mut GraphModel, command: &Value) -> String {
    let applied = model
        .apply_json(&command.to_string())
        .unwrap_or_else(|e| panic!("{command}: {e}"));
    applied.result.as_str().unwrap_or_default().to_owned()
}

/// A project drawing the output of the group in `SOURCE`.
fn model() -> GraphModel {
    let built = build(SOURCE).unwrap_or_else(|errors| panic!("{errors:?}"));
    let reference = built.entries.last().expect("a group").id.clone();
    let mut model = GraphModel::default();
    let at = json!({ "x": 0, "y": 0 });
    apply(
        &mut model,
        &json!({ "kind": "importGroups", "args": { "files": [{ "groups": built.entries }] } }),
    );
    let group = apply(
        &mut model,
        &json!({ "kind": "addMenuEntry", "args": {
            "entry": { "key": format!("group:{reference}") }, "position": at
        } }),
    );
    let output = apply(
        &mut model,
        &json!({ "kind": "addNode", "args": { "nodeType": "frag-output", "position": at } }),
    );
    let definition = model
        .project()
        .document(&reference)
        .expect("the definition");
    let handle = definition.outputs[0].id.clone();
    apply(
        &mut model,
        &json!({ "kind": "connect", "args": { "connection": {
            "source": group, "sourceHandle": handle, "target": output, "targetHandle": "color"
        } } }),
    );
    model
}

/// The draws and dispatches of each of the first two frames.
fn work(model: &GraphModel) -> [(usize, usize); 2] {
    let plan = model.generate().unwrap_or_else(|e| panic!("{e}")).plan;
    let (player_plan, program) = to_player_plan(&plan).unwrap_or_else(|e| panic!("{e}"));
    let mut player = Player::load(player_plan, program).expect("the player loads");
    player.set_canvas(64, 64);
    [0.0, 1.0].map(|frame| {
        let inputs = FrameInputs {
            time: frame / 60.0,
            delta: 1.0 / 60.0,
            frame,
        };
        player
            .frame(inputs, ColourSpace::Srgb, None, false)
            .expect("the frame records");
        let words = player.commands();
        let mut found = (0, 0);
        let mut at = 0;
        while at + 1 < words.len() {
            match words[at] {
                DRAW => found.0 += 1,
                DISPATCH => found.1 += 1,
                _ => {}
            }
            at += words[at + 1] as usize;
        }
        found
    })
}

#[test]
fn passes_of_a_group_are_left_out_after_the_first_frame() {
    let [(draws, dispatches), (later_draws, later_dispatches)] = work(&model());
    assert_eq!(dispatches, 1);
    assert!(draws > 1, "{draws} draws");
    assert_eq!(later_dispatches, 0);
    // The frame itself.
    assert!(later_draws <= 1, "{later_draws} draws");
}
