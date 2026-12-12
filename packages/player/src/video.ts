import {
	BlobSource,
	EncodedPacketSink,
	Input,
	type InputVideoTrack,
	MATROSKA,
	MP4,
	QTFF,
	VideoSampleSink,
	WEBM,
} from "mediabunny";

export function openInput(file: Blob): Input {
	return new Input({ formats: [MP4, QTFF, WEBM, MATROSKA], source: new BlobSource(file) });
}

export function sinksOf(track: InputVideoTrack) {
	return { sink: new VideoSampleSink(track), packets: new EncodedPacketSink(track) };
}
