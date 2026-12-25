---
"$runtime": minor
"$editor": minor
"$player": minor
---

Projects run on WebGL2 where WebGPU isn't available, except for features that need WebGPU, which are listed. There, a project's shaders compile together, in the background where the browser allows it, so the page doesn't stall meanwhile.

On WebGL2, a video frame uploads in about 9 ms at 1080p, where it took about 16 ms before, whatever its pixel format. Its picture is now the same as WebGPU's: before, chroma at colour edges differed by up to about 100 steps of 255.
