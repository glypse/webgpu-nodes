---
"$core": minor
---

Gaussian Blur and Box Blur draw about a quarter faster when separable, at any radius up to 511 pixels, unless their edges are transparent. Gaussian Blur also has a Quality setting: Exact, the default, or Auto, which blurs a smaller copy of the picture above a radius of 64 pixels, for the same look: about twice as fast at a tenth of a 1080p canvas' height, and nearly five times at three tenths. Auto needs a radius that's the same for the whole picture: a radius that varies per pixel is an error on the blur, with the reason on the link, and the radius keeps its stored value.
