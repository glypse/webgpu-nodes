---
"$editor": minor
"$core": minor
---

A code pane edits the group it was opened on, or else the document the editor is showing, as group text. The text is highlighted from the core's own tokens, and checked as you type: errors and notes appear at their positions, a note's quick fix applies the editor's spelling, hovering a name shows its declaration or a node's or group's signature at once, and F12 or Ctrl/Cmd+click goes to a name's definition. Completions offer the nodes, the standard library's groups and the project's own groups, with their sockets and variant values; a group's completions leave out the group itself and any group that calls it. Apply (Ctrl/Cmd+Enter) changes the project as one undo step; a text with errors is kept, with its errors shown, and the project is left as it was. The pane shows the project's text again when it changes elsewhere, unless the pane has unsaved edits. The pane loads only when it's opened. A group block that names no group in the project creates one, in the add menu. A group node's copy button copies the group as group text.
