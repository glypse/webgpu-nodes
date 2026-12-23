---
"$core": minor
---

Pixel Sort is in the standard library. It sorts runs of selected pixels along lines of four shapes, ascending or descending: straight lines at any angle, rings around a centre, the arms of a spiral, or lines read from a field texture, which gives each pixel its line and its place along it. The key can be a colour channel, the minimum or maximum, luma, an HSV, HSL, Oklab or Oklch component, the distance to a colour, or a texture. What's sorted is a range of the key or a mask texture, and can be inverted and smoothed. Runs can be cut at a maximum length and at random. It gives the sorted colour and the mask.
