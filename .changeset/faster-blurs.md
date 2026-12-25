---
"$core": minor
---

Gaussian Blur and Box Blur draw about a quarter faster when separable, at any radius up to 511 pixels, unless their edges are transparent. Gaussian Blur also has a Quality setting: Auto, the default, which blurs a smaller copy of the picture above a radius of 64 pixels, for the same look: about twice as fast at a tenth of a 1080p canvas' height, and nearly five times at three tenths; or Exact. Where the radius varies per pixel, Auto acts as Exact, with no error, however deep in groups the blur is: the stored setting stays Auto. A variant of a group's enum can name the variant an instance acts as in such a case (`@falls_back_to(exact)` before the variant, in group text).
