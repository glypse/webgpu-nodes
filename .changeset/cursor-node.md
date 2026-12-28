---
"$core": minor
"$editor": minor
"$player": minor
"$runtime": minor
---

Cursor, Touch and Gamepad, nodes that give a shader what the person at the screen does.

Cursor gives the pointer: its position in UV (origin bottom left, y up, beyond 0 to 1 outside the canvas) and in pixels, whether it is inside the canvas, the wheel movement since the last frame, and for the left, middle and right buttons whether each is down and whether it went down or up in this frame. It follows the mouse, a pen or the first finger anywhere in the window, and keeps the last position beyond it. Clicks and wheel movement count when they start over the canvas.

Touch follows one finger, picked by its `index` (0 to 9): its position in UV and in pixels, whether it is down, whether it landed or lifted in this frame, its pressure, an id that is new for each landing, and the number of fingers down. Every finger counts, not only the first; a finger that lands takes the lowest free index and keeps it until it lifts, and one that landed beside the canvas is the page's. After it lifts its position and id stay.

Gamepad reads the gamepad picked by `index` (0 to 3), if its mapping is the standard one: connected, both sticks (-1 to 1, y up, zero inside the `dead zone` input and rescaled from its edge), both triggers, the d-pad, and each button by its position (south, east, west, north, the bumpers, select, start and the stick presses). The browser hides a gamepad until a button is pressed on it, so the preview says to press one. It is read once for each frame, and while the preview is paused it is watched at the display's rate and the frame is drawn again when a value changes.

A click or tap shorter than a frame still shows, as a frame with the button down and pressed and then one with it up, and several between frames show one after the other. The preview and exported components read them from their own canvas, and a component whose project has none of the nodes listens to nothing. While the preview is paused, moving the pointer, clicking or touching draws the frame again at the same time. A component never stops its page from scrolling by default, and the browser then ends a finger when the page starts to scroll; when the project reads Touch or the Cursor, the export dialog offers "Touch: scroll the page | draw", and drawing sets `touch-action: none` on the canvas. The element's `touch` attribute and property (`scroll` or `draw`, and a prop of every framework component) changes it while it draws. An agent's `render` takes `live` values to draw with, and `export_component` takes `touch`. A link into the `index` of a Touch or Gamepad, which is fixed when compiling, is warned about on the node.
