---
"$core": minor
"$runtime": minor
"$editor": minor
"$web": minor
---

Add a timeline pane under the preview and graph, with playback controls: play and pause (Space), step a frame back or forward (, and .), go back to the start (Home), and scrub or type the current frame. It shows the time and the frame rate, which opens the time settings; the Display menu can play and pause too. While playing, the frame rate shows the rate frames are drawn at against the rate playback aims for (e.g. 45/60 fps), the mean time per frame in milliseconds and, where the browser can time it, the GPU time per frame, each in red when it falls behind; in real time, the rate aimed for is the display's refresh rate. Hovering it gives the longest frame of the last second and the display's refresh rate. The Time node has a Frame output next to Seconds: the index of the frame drawn, an unsigned integer counting from 0.
