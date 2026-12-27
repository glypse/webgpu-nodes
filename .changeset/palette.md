---
"$core": minor
"$editor": minor
---

Palette, a standard library group that maps a color to a palette of up to 8 picked colors or the texels of a texture, such as a rendered Color Ramp, choosing the nearest or dithering between the two that mix closest to it. A lookup cube built once for the palette finds each color's nearest, the same one as measuring every color; the partner is searched among every color, so a few colors cost little and 256 cost about 8 milliseconds a frame at 1080p, less in blocks.
