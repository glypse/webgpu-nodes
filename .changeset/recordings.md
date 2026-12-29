---
"$core": minor
"$editor": minor
"$player": minor
"$runtime": minor
---

Recordings of live values: the Timeline's Record button plays the project from 0 and records the live values it reads (the Cursor, Touch, Gamepad, and a Webcam's pictures while the page lives) until it is stopped by the button or Escape. The recording is kept in the project as an asset, listed in the Assets panel with its length and what it holds.

The Timeline's "Live inputs" menu plays a recording in place of the devices, and "Live" gives them back. A recording can be renamed and deleted, and undo brings a deleted one back; deleting or undoing the one playing gives the devices back.

The video export has a "Live inputs" choice: the export draws with a recording's values, and its duration becomes the recording's. The dialog says when a recording's webcam pictures are gone after a reload, so a Webcam shows nothing in its frames.

A Body Tracking's points are kept too: a recording holds the points of each set its tracker's plan reads, in the Assets panel's line as "Body tracking", and playing it back gives the same points with no camera open and no tracker running, even after its Quality changes.

The preview says when a recording's webcam pictures stop, because their memory is full or this browser can't compress video; the values go on.
