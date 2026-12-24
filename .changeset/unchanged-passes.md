---
"$core": minor
"$editor": minor
---

Previews and exported components keep a pass's result while what it was made from stays the same, so still images, unchanged branches and paused frames cost almost nothing on the GPU. A video counts as the same while it shows the same decoded frame: a 30 fps video in a 60 Hz preview redraws its passes 30 times a second, not 60, and a pass that reads the time still redraws every frame.
