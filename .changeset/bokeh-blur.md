---
"$editor": minor
"$core": minor
---

Bokeh Blur, a standard library group that blurs like a camera lens: each bright point spreads into the shape of the aperture. Amount picks a uniform blur, a Blur Map that sets each pixel's radius from an image or from data, or Depth, which blurs by distance from a focus with separate near and far amounts. The aperture is a number of blades with curvature, rim and rotation, or an image. Radius and Max Radius are fractions of the canvas' height. Quality picks Draft, Normal, High or Reference: Draft blurs a uniform aperture at half the canvas' size, Normal does so once the radius is 12 pixels or more, and Reference gathers every pixel within each radius, the exact result the other qualities approximate. Draft and Normal gather a blur map, depth or a custom aperture at half size.

A blur map, a depth blur or a custom aperture gathers samples from the picture, but the lone bright points in it, at least four times as bright as every pixel round them and farther from the picture's edges than their blur reaches, are drawn in the shape of the aperture, as Reference draws them, three to a 16 pixel square at most. Other bright areas come out softer, and speckled at their edge, than in the uniform blur. Rim applies to blades only.
