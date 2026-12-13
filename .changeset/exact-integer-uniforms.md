---
"$core": patch
"$player": patch
---

Integer inputs keep their exact value in the preview: an i32 or u32 above 2^24 reaches the shader as that integer, not rounded to a nearby float.
