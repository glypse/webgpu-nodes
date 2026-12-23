---
"$core": patch
---

Optical Flow is about a third faster and uses less memory: each step keeps one intermediate texture of gradients instead of two of their products, reads fewer pixels, and its flow is in half floats.
