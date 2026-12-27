---
"$core": patch
---

The editor's first load is about 1.3 MB smaller over gzip (0.85 MB with brotli): the standard library of groups ships in a compact binary form instead of its JSON, and the ids that follow from a group's names are made again when it loads.
