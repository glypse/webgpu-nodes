---
"$editor": minor
"$core": minor
---

A code pane edits the group it was opened on, or else the document the editor is showing, as group text. The text is highlighted and checked as you type: errors and notes appear at their positions, and completions offer the nodes, groups, sockets and variant values the registry knows. Apply (Ctrl/Cmd+Enter) changes the project as one undo step; a text with errors is kept, with its errors shown, and the project is left as it was. The pane shows the project's text again when it changes elsewhere, unless the pane has unsaved edits. The pane loads only when it's opened. A group block that names no group in the project creates one, in the add menu. A group node's copy button copies the group as group text.
