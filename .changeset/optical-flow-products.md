---
"$core": patch
---

Optical Flow is slightly faster and uses less memory: each step keeps one intermediate texture of gradients instead of two of their products.
