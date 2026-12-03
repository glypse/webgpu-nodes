---
"$core": minor
"$runtime": minor
"$editor": minor
"$web": minor
---

The graph engine (editing rules, type inference, analyses, shader generation and the standard library) runs in Rust compiled to WebAssembly. Edits and shader generation are faster, most of all in large graphs, and undoing or redoing a change to the shader is almost instant.
