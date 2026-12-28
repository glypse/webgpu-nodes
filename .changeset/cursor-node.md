---
"$core": minor
"$editor": minor
"$player": minor
"$runtime": minor
---

Cursor, a node that gives a shader the pointer: its position in UV (origin bottom left, y up, beyond 0 to 1 outside the canvas) and in pixels, whether it is inside the canvas, the wheel movement since the last frame, and for the left, middle and right buttons whether each is down and whether it went down or up in this frame. It follows the mouse, a pen or the first finger anywhere in the window, and keeps the last position beyond it. Clicks and wheel movement count when they start over the canvas. A click shorter than a frame still shows, as a frame with the button pressed and then one with it released, and two quick clicks show as two. The preview and exported components read it from their own canvas, and a component whose project has no Cursor listens to nothing. While the preview is paused, moving the pointer or clicking draws the frame again at the same time. An agent's `render` takes `live` values to draw with.
