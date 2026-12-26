---
"$core": patch
---

Fixed a number changed in the editor, a Curve's factor or a colour say, showing its old value after an edit elsewhere made a new shader: the preview kept drawing the earlier number until the node was edited again. A new shader now has the values the project has.
