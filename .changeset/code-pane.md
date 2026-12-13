---
"$editor": minor
"$core": minor
---

A code pane edits node groups as TypeScript. It checks the script with the TypeScript compiler (completions, hover and type errors, against the `@webgpu-nodes/groups` declarations) and runs it as you type, so the group it defines appears in the add menu and its builder errors show at their lines. A group made this way keeps its source: Edit as code opens it in a code pane, and a group without source can be copied as TypeScript. The pane loads only when it's opened.
