import type {
	ConversionOptions,
	InputVideoTrack,
	VideoSource,
} from "mediabunny";

// Look up the preceding picture in presentation order, not decode order.
export async function keepLastPicture(
	track: InputVideoTrack,
	source: VideoSource,
	start = 0,
	videoEnds?: Map<number, number>,
	visibleEnd = Infinity,
) {
	const { EncodedPacketSink, EncodedVideoPacketSource, VideoSampleSource } =
		await import("mediabunny");
	const sink = new EncodedPacketSink(track);
	const metadata = { metadataOnly: true };
	const last = await sink.getPacket(Infinity, metadata).catch(() => null);
	if (
		!last ||
		last.duration ||
		last.timestamp < start ||
		last.timestamp >= visibleEnd
	)
		return;
	// MP4 muxing derives every earlier decode duration from the following packet.
	const next = await sink.getNextPacket(last, metadata).catch(() => undefined);
	if (next !== null) return;
	const scale = await track.getTimeResolution().catch(() => 0);
	if (!scale) return;
	const previous = await sink
		.getPacket(last.timestamp - 0.5 / scale, metadata)
		.catch(() => null);
	if (!previous || previous.timestamp >= last.timestamp) return;
	const duration = Math.min(
		1,
		last.timestamp - previous.timestamp,
		visibleEnd - last.timestamp,
	);
	const time = last.timestamp - start;
	const correctedEnd = last.timestamp + duration;
	if (source instanceof EncodedVideoPacketSource) {
		const add = source.add.bind(source);
		source.add = (packet, meta) => {
			if (!packet.duration && packet.timestamp === time) {
				packet = packet.clone({ duration });
				videoEnds?.set(track.id, correctedEnd);
			}
			return add(packet, meta);
		};
	} else if (source instanceof VideoSampleSource) {
		const add = source.add.bind(source);
		source.add = (sample, options) => {
			if (!sample.duration && Math.abs(sample.timestamp - time) < 0.000001) {
				sample.setDuration(duration);
				videoEnds?.set(track.id, correctedEnd);
			}
			return add(sample, options);
		};
	}
}

export async function initVideoConversion(
	options: ConversionOptions,
	videoEnds?: Map<number, number>,
	visibleEnds?: ReadonlyMap<number, number>,
) {
	const { Conversion } = await import("mediabunny");
	const { output, input, trim } = options;
	if (trim?.end !== undefined) return Conversion.init(options);

	// Conversion creates the sources in utilizedTracks order. A process callback
	// would force even a packet copy through a decoder and encoder.
	const sources: VideoSource[] = [];
	const add = output.addVideoTrack;
	output.addVideoTrack = (source, metadata) => {
		sources.push(source);
		return add.call(output, source, metadata);
	};
	const conversion = await Conversion.init(options).finally(() => {
		output.addVideoTrack = add;
	});
	if (!sources.length) return conversion;
	const tracks = conversion.utilizedTracks;
	const start =
		trim?.start ?? Math.max(0, await input.getFirstTimestamp(tracks));
	let index = 0;
	for (const track of tracks) {
		if (!track.isVideoTrack()) continue;
		const source = sources[index++];
		if (!source) continue;
		const end = visibleEnds?.get(track.id);
		await keepLastPicture(track, source, start, videoEnds, end);
	}
	return conversion;
}
