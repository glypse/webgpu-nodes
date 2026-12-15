---
"$editor": minor
"$core": minor
"$player": minor
---

Audio files drive shaders. An audio file is an asset (WAV, and the formats the browser decodes: MP3, Ogg, AAC), analysed once when it loads and played with the project's clock, so what's heard and what the frame reads are in step. Audio In gives a file's samples; Level gives their RMS and peak; Spectrum gives the frequency bins of a window; Bands reduces a spectrum to logarithmic or mel-spaced bands; Smooth and Envelope follow a value over time; Onset detects spectral changes. Block to Frame reduces block values to a frame value (the latest, the peak or the mean over the frame's time since the last frame), which feeds uniforms like any other frame value. Array to Texture puts a block of values (a spectrum, bands, or samples) into a one-row texture that shaders read with Load Texel. Features are read for the sample being heard, offset by the output's latency. Audio doesn't reach exported components yet.
