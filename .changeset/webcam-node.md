---
"$core": minor
"$editor": minor
"$player": minor
"$runtime": minor
---

Webcam, a node that gives a shader the picture of a camera, as a texture to sample, size and filter like an Image or a Video.

Its `Mirror` setting is on by default, as people expect of their own picture, and flips the picture horizontally as it is uploaded; its camera menu lists the cameras the browser names (once it has permission), with "Default" first. A camera's id belongs to one browser and site, so the project keeps the choice but another machine, or an exported component, reads the default camera without an error. Until there is a picture, or without permission, a device or a secure page, the texture is transparent and 1 by 1, and the preview says why: refused, none found, in use by another program, an insecure page or a policy that blocks it. A camera unplugged while running says so and comes back when one is plugged in.

The browser asks for the camera the first time a project needs it. Nodes reading the same camera share one stream, and it stops (the camera's light goes off) when no node reads it any more. A paused preview keeps its stream and its picture, which changes only when something asks for a frame. An image export takes the picture the camera has, and a video export shows the picture it had when the export started in every frame, which the dialog says.

A component asks for the camera when it starts to play, and gives it back when it is paused, scrolled out of view or removed; paused, it keeps showing the last picture. The camera is asked for 1920 by 1080 at 30 frames a second and gives the nearest it has. The export dialog says that the page must be secure (HTTPS) and, inside an iframe, allow it with `allow="camera"`. When the camera can't open, the component draws a transparent picture, dispatches a `cameraerror` event and sets its `cameraProblem` property. A component without the node carries no camera code.
