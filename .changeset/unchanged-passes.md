---
"$core": minor
"$editor": minor
---

Previews and exported components keep a pass's result while what it was made from stays the same, so still images, unchanged branches and paused frames cost almost nothing on the GPU. A canvas keeps the picture it shows until a draw changes it, so a playing still submits no GPU work and isn't presented again. A video counts as the same while it shows the same decoded frame: a 30 fps video in a 60 Hz preview redraws its passes 30 times a second, not 60, and a pass that reads the time still redraws every frame. Drawing a frame makes less garbage for the browser to collect, and a video with transparency uploads faster on WebGPU.
