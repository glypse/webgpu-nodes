---
"$core": patch
"$editor": patch
---

Exported components can no longer run code hidden in a project's labels, audio files with a sample rate outside 8 to 384 kHz are refused, and the MCP server answers wrong pairing codes more and more slowly. Pairing codes are eight letters and digits, typed in any case with or without spaces and dashes. The MCP server won't replace a file that isn't a project unless `overwrite` is set, and an export won't replace files that an earlier export didn't write. A group that expands to more than 1,000,000 instances, or an expression nested deeper than 256 levels, is an error rather than a hang or a crash. Group text prints a chain of more than 32 nodes as several expressions, so it reads back. The group language server follows a link to a folder once, so a link back up the tree no longer loops, and the native renderer refuses a project file that inflates past 4 GiB.
