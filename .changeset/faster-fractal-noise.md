---
"$core": patch
---

Fractal Noise and Fractal Voronoi find each octave's scale and weight by multiplying the last one's, where they computed two powers per octave for every pixel. The picture is the same but for rounding. The Fractal Octave helper has a Fraction output: how much of the octave Detail lets through.
