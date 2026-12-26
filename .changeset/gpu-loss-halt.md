---
"$editor": minor
"$player": minor
---

When the GPU is reset while a frame is being drawn, the editor stops drawing that program, makes a new device and says so, with a "Run again" button. The stop stays across a reload for 5 minutes, so a program that keeps resetting the GPU doesn't cost the browser its GPU. If the browser then gives no GPU at all, the editor says to save the project, reload, and restart the browser if that doesn't help. Exported components recover from a lost GPU once, and report an error if it is lost again within 5 minutes.
