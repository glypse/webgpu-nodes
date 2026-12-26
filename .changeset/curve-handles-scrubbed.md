---
"$core": patch
---

Fixed a Curve drawn wrong after its handles were scrubbed: going back to a curve drawn a moment before, or changing the factor, drew it with every segment at zero until the curve was edited again.

Dragging or scrubbing a Curve's points and handles no longer makes the shader again, unless the curve is worked out once per frame, for a value that is the same for every pixel.
