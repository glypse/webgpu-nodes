//! Node sizes and handle offsets, as the front end draws them, or estimated
//! from what a node shows when they can't be measured.

use crate::types::InputControl;

/// A node's size and the vertical offset (from its top) of each of its handles.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NodeGeometry {
    pub width: f64,
    pub height: f64,
    /// Handle id and its offset, in the order the handles are drawn.
    pub inputs: Vec<(String, f64)>,
    pub outputs: Vec<(String, f64)>,
}

/// What a node shows, top to bottom, for estimating its geometry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NodeRows {
    /// The node's width, from its class (the editor's CSS) or the default.
    pub width: f64,
    /// Rows above the handles (settings, type picker…), the title excluded.
    pub header: usize,
    pub outputs: Vec<String>,
    /// Rows without a handle at the end of the outputs, by height (a button to add a socket).
    pub outputs_spare: Vec<f64>,
    /// A widget between the outputs and the inputs, in pixels (0 for none).
    pub widget: f64,
    pub inputs: Vec<InputRow>,
    /// Rows without a handle at the end of the inputs, by height.
    pub inputs_spare: Vec<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct InputRow {
    pub id: String,
    /// The height of the input's editor, under its label, when it shows one.
    pub editor: Option<f64>,
}

// The estimate follows the front end's measures (the node components and the
// editor's theme): a title of 45 px with 36 px per header row, a body padded by
// 12 px, rows of 24 px with 4 px between sections and rows.
const TITLE: f64 = 45.0;
const HEADER_ROW: f64 = 36.0;
/// The body's padding above and below its rows.
const BODY_PADDING: f64 = 12.0;
/// A row of a node: a line of text or a control, at least this tall.
pub const ROW: f64 = 24.0;
const GAP: f64 = 4.0;
/// An input's label above its control: a line of text and the gap under it.
const LABEL: f64 = 18.0;
/// A control's box, and the 1 px border between two components' boxes.
const BOX: f64 = 32.0;
const BOX_BORDER: f64 = 1.0;
/// A button to add a socket, under a zone's sockets.
pub const SOCKET_BUTTON: f64 = 28.0;

/// The width of a node the editor doesn't measure: the default card width, which the editor's
/// CSS gives every node but the wider ones (`estimated_width`).
pub const DEFAULT_WIDTH: f64 = 220.0;

/// The height of the editor under an input's label, for a control of `components` values.
pub fn editor_height(control: &InputControl, components: usize) -> f64 {
    let boxes = components.max(1) as f64;
    match control {
        InputControl::Enum { .. } => LABEL + BOX,
        InputControl::Color => LABEL + BOX,
        InputControl::Number { .. } | InputControl::Toggle { .. } | InputControl::Wheel => {
            LABEL + BOX * boxes + BOX_BORDER * (boxes - 1.0)
        }
    }
}

pub fn estimate_node_geometry(rows: &NodeRows) -> NodeGeometry {
    let title = TITLE + HEADER_ROW * rows.header as f64;
    // The body's first row starts under its top padding.
    let top = title + BODY_PADDING;
    let mut outputs = Vec::with_capacity(rows.outputs.len());
    let mut at = top;
    for id in &rows.outputs {
        outputs.push((id.clone(), at + ROW / 2.0));
        at += ROW + GAP;
    }
    let outputs_height = section(
        rows.outputs
            .iter()
            .map(|_| ROW)
            .chain(rows.outputs_spare.iter().copied()),
    );
    let mut below = top + outputs_height + GAP;
    if rows.widget > 0.0 {
        below += rows.widget + GAP;
    }
    let mut inputs = Vec::with_capacity(rows.inputs.len());
    let mut at = below;
    for input in &rows.inputs {
        let height = input.editor.unwrap_or(ROW);
        inputs.push((input.id.clone(), at + height / 2.0));
        at += height + GAP;
    }
    let inputs_height = section(
        rows.inputs
            .iter()
            .map(|input| input.editor.unwrap_or(ROW))
            .chain(rows.inputs_spare.iter().copied()),
    );
    let body = 2.0 * BODY_PADDING
        + outputs_height
        + GAP
        + if rows.widget > 0.0 {
            rows.widget + GAP
        } else {
            0.0
        }
        + inputs_height;
    NodeGeometry {
        width: rows.width,
        height: title + body,
        inputs,
        outputs,
    }
}

/// The height of a list of rows with a gap between each, none when it has no rows.
fn section(heights: impl Iterator<Item = f64>) -> f64 {
    let heights: Vec<f64> = heights.collect();
    if heights.is_empty() {
        return 0.0;
    }
    heights.iter().sum::<f64>() + GAP * (heights.len() as f64 - 1.0)
}
