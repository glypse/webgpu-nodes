---
"$core": patch
---

A vector literal next to a linked operand keeps all its components: `x + vec2i(7, 9)` adds 7 and 9, where it used to add 7 to both. This holds for `+`, `*`, `min` and `max`, with the literal on either side.
