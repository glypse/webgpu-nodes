---
"$player": patch
---

Images that are 8 bits a channel in sRGB take half the memory, 4 bytes a texel instead of 8 (a 4K still, 33 MB instead of 66), and load without a decoding pass: the GPU decodes them as shaders sample, before it filters. On WebGPU, WebGL 2 and the native player alike. Linear values differ from before by up to half a percent (a 4K image that is white at its brightest differs by 0.004 at most), and every 8-bit value still shows as the same colour on screen. 16-bit images, and on WebGPU wide-gamut ones, keep their precision and range. On WebGL 2 every image is kept as bytes, since its 8-bit staging copy already was all the precision it had, even a 16-bit image.
