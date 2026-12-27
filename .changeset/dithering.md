---
"$core": minor
"$editor": minor
---

Dithering, a standard library group that reduces an image to a few levels per component, in sRGB, linear RGB, HSV, OKLab, OKLch or luma, or to a palette, with an adjustable pixel size and 45 threshold patterns: Bayer matrices, noises, halftone dots, lines, your own threshold map, shapes, line and tile patterns, and organic ones. A second pattern can be mixed in, by one amount or by a mask; two patterns that share a period can shift a grey's brightness. Even Tones keeps greys their brightness when a shape has few cells. Blocks keep their brightness by default. Dither Pattern gives the thresholds on their own. Colored areas in HSV, OKLab and OKLch drift from the source with few levels. Blue noise needs WebGPU. A palette is matched once per block, so blocks make a large palette cheap.
