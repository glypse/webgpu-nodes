---
"$core": minor
"$runtime": minor
"$theme": minor
"$editor": minor
"$web": minor
---

In a Display P3 project, OKLch colours keep their Display P3 saturation in the preview and PNG exports: the Color node, OKLch Gamut Map and In Display Gamut (formerly In sRGB Gamut) fit colours to the gamut of what's drawn, Display P3 on a P3 canvas and sRGB in videos, and a new Clip to Display Gamut node clamps a colour to that gamut. The colour picker follows the project's colour space too: its OKLch wheel and lightness bar show and outline the Display P3 gamut (reaching further in chroma), its swatches and the colour inputs' show Display P3 colours, and its hex field reads and writes Display P3 hex.
