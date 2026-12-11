---
"$core": patch
---

Mix gives the right value for endpoints far apart, such as -3e38 and 3e38, on GPUs where it gave Infinity.
