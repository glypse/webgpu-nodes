---
"$core": minor
"$editor": minor
"$player": minor
"$runtime": minor
---

Body Tracking, Body Point, Body Points and Face Expression: nodes that follow the hands, the body and the face of the people in a Webcam, a Video or an Image, and give a shader their points.

A Body Tracking takes a picture from a Webcam, a Video or an Image (straight or through groups and reroutes; anything else is an error on the node) and gives `tracking`, a link of its own with its own colour and shape, which crosses group inputs and outputs. It has the models to run (Hands on by default, Body, Face), the body quality (Lite, Full, Heavy), how many people to look for (1 to 4), how much to smooth the points (0 to 1, steady at 0.5; a value linked in, such as a Time's, is read each frame, and changing it never makes a new plan) and whether to run on the graphics card or the processor.

Body Point gives one point of a person: its `position` in UV (y up, on the picture as the Webcam shows it, mirrored when it is), its relative `depth` (nearer is larger), its `metres` (body and hands, else 0), its `confidence` and whether it is `seen`. Its menu lists the right hand's 21 points (a new one starts on its Index tip), the left hand's, the body's 33 and the face's named points, grouped, and "Face, by number" takes any of the 478 by index. A point that isn't seen keeps its last position. Left and right are the person's own. Body Points gives a whole set (Right hand, which a new one starts on, Left hand, Body, Face) as a buffer of `vec4f` (position, depth, confidence; zero where a point isn't seen) with its `count`, and needs WebGPU, like every buffer. Face Expression gives one of the model's expressions, from 0 to 1, by name: its menu is in groups (Jaw, Mouth, Eyes, Brows, Cheeks and nose), starts on Jaw open, and leaves out Neutral, which the model gives about 0 for.

A Video or an Image is analysed once, ahead of the preview: its points are read at the time the Video shows, so they follow its speed, start, end and a linked `time` exactly, scrubbing and paused previews show the same points, and an image's are there at once. While a file is analysed the preview says "Tracking <file name>: 42%", and a video export waits for the analysis, cancellable, before it renders. Replace a file and its points are analysed again. A Webcam's points are still tracked live.

Only the models that are on and read by a node run, and Body Trackings that look at the same picture with the same settings are one tracker: a project that reads nothing from it costs nothing. The menus are searched and written in group text like any other setting.

An export carries what its tracking needs. A camera's body tracking runs MediaPipe on the visitor's page: the component ships its worker, MediaPipe's runtime and the models the project uses, with their licences and a README, and its worker blocks MediaPipe's usage reports to Google, so no picture or report leaves the visitor's device. The export dialog says what that adds in megabytes and what the page's policy must allow. A video's or an image's points are analysed in the editor and written beside the component as files, so visitors download no tracking model. A component whose tracking can't run dispatches a `trackingerror` event, gives the reason as its `trackingProblem`, and draws without the points.
