---
"$core": patch
"$player": patch
---

A loop no longer draws a pass that only copies one texture into its items: a loop's next step takes the texture of the result it copies, and its first step reads the texture it starts from where it is. Frames with nested loops, such as optical flow and the glow pyramid, take a few percent less GPU time, with the same picture.
