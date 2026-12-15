---
"$editor": minor
---

An AI agent can connect to the open project from File → Connect an agent… with the pairing code its MCP server shows. The agent's edits appear in the editor and join its undo history. An agent reads a project as group text: each node is a `let` named by the name it was given, or by a short handle where it has none, and a node read by one other node is written inline. An agent edits with group text too: `graph_edit` takes `let`, `delete`, `rename`, `name.socket = …` and sink statements, applies them as one undo step, keeps the ids of the nodes an edit leaves unchanged, and its `group` blocks create project groups that the rest of the text can call.
