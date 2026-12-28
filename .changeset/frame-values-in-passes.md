---
"$core": patch
---

Work that is the same for every pixel is done once per pass inside a Passes zone too, where every pixel repeated it: Pixel Sort's blurred mask no longer works out its Gaussian's settings per pixel. A value that several nodes compute alike is worked out once per frame (the demo project's frame takes 100 steps, not 119), and more shaders are kept when a link is added.
