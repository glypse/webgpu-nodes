---
"$core": patch
"$editor": patch
---

Shaders no longer carry `let`s that only copy a value or that nothing reads. A `let` whose value is another name uses that name directly, and a `let` nothing reads goes when its value has no effect, along with whatever only it read. Exported components are smaller for it, and the shaders the editor compiles read the same.
