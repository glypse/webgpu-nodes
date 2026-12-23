---
"$core": minor
"$editor": minor
---

Palette, a standard library group that maps a color to a palette of up to 8 picked colors or the texels of a texture, such as a rendered Color Ramp, choosing the nearest or dithering between the two that mix closest to it. Every pixel searches the whole palette: a few colors cost little, hundreds cost tens of milliseconds a frame at 1080p.
