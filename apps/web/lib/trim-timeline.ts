import {
	ALL_FORMATS,
	BlobSource,
	EncodedPacketSink,
	Input,
	type InputTrack,
} from "mediabunny";
import { readMp4Presentation } from "./mp4-presentation";

export type Limits = { start: number; end: number };
type Item = {
	original?: number;
	timestamp: number;
	duration: number;
	bits: number;
};
type Timeline = {
	first: number;
	last: number;
	count: number;
	gap: number;
	overlap: number;
};
export type Selection = {
	video: number[];
	firstPicture?: number;
	sourceRate: number;
	sound: Timeline | null;
	begin: number;
	end: number;
};
function check(valid: boolean, part: string): asserts valid {
	if (!valid) throw Error(`incomplete ${part}`);
}
async function read(track: InputTrack, signal: AbortSignal, cut?: Limits) {
	const sink = new EncodedPacketSink(track);
	const flags = { metadataOnly: true };
	const from = cut ? await sink.getKeyPacket(cut.start, flags) : null;
	const rows: Item[] = [];
	let nextKey: number | undefined;
	for await (const packet of sink.packets(
		from ?? undefined,
		undefined,
		flags,
	)) {
		signal.throwIfAborted();
		// Open GOPs can present the packets following a key picture before it.
		if (nextKey !== undefined && packet.timestamp > nextKey) break;
		if (cut && packet.timestamp >= cut.end && packet.type === "key")
			nextKey = packet.timestamp;
		const { timestamp, duration } = packet;
		check(
			Number.isFinite(timestamp + duration) &&
				(cut ? duration > 0 : duration >= 0),
			"clock",
		);
		if (
			cut &&
			(timestamp + duration <= cut.start + 1e-7 || timestamp >= cut.end - 1e-7)
		)
			continue;
		const start = cut ? Math.max(0, timestamp - cut.start) : timestamp;
		const end = cut
			? Math.min(timestamp + duration, cut.end) - cut.start
			: timestamp + duration;
		rows.push({
			timestamp: start,
			...(cut && start === 0 && { original: timestamp }),
			duration: end - start,
			bits: packet.byteLength * 8 * ((end - start) / duration),
		});
		check(rows.length <= 500000, "metadata budget");
	}
	rows.sort((a, b) => a.timestamp - b.timestamp);
	if (!cut) {
		for (let i = 0; i + 1 < rows.length; i++) {
			const current = rows[i],
				next = rows[i + 1];
			if (current && next && current.duration === 0)
				current.duration = next.timestamp - current.timestamp;
		}
	}
	return rows;
}
function limits(rows: Item[]): Timeline {
	const first = rows[0]?.timestamp;
	check(first !== undefined, "empty");
	let last = first,
		gap = 0,
		overlap = 0;
	for (const r of rows) {
		gap = Math.max(gap, r.timestamp - last);
		overlap = Math.max(overlap, last - r.timestamp);
		last = r.timestamp + r.duration;
	}
	return { first, last, count: rows.length, gap, overlap };
}
function stamps(rows: Item[]) {
	const flat: number[] = [];
	for (const row of rows) flat.push(row.timestamp, row.duration);
	return flat;
}
export async function plan(
	video: InputTrack | null,
	audio: InputTrack | null,
	cut: Limits,
	signal: AbortSignal,
	soundEnd = cut.end,
): Promise<Selection> {
	const pictures = video ? await read(video, signal, cut) : [];
	if (video) {
		const bounds = limits(pictures);
		check(bounds.gap <= 0.0011 && bounds.overlap <= 0.0011, "source frames");
	}
	const sound = audio
		? limits(await read(audio, signal, { start: cut.start, end: soundEnd }))
		: null;
	if (sound)
		check(sound.gap <= 0.0011 && sound.overlap <= 0.0011, "source samples");
	const seconds = pictures.reduce((sum, row) => sum + row.duration, 0);
	const sourceRate = seconds
		? pictures.reduce((sum, row) => sum + row.bits, 0) / seconds
		: 0;
	if (video)
		check(Number.isFinite(sourceRate) && sourceRate > 0, "source rate");
	return {
		video: stamps(pictures),
		firstPicture: pictures[0]?.original,
		sound,
		begin: cut.start,
		end: cut.end,
		sourceRate,
	};
}
export function checkFrames(
	expected: number[],
	seen: number[],
	tolerance: number,
) {
	check(seen.length === expected.length, "picture count");
	for (let i = 0; i < expected.length; i += 2) {
		const time = seen[i],
			duration = seen[i + 1],
			first = expected[i],
			span = expected[i + 1];
		check(
			time !== undefined &&
				duration !== undefined &&
				first !== undefined &&
				span !== undefined,
			"picture timing",
		);
		check(Math.abs(time - first) <= tolerance, "picture time");
		if (duration === 0 && i === seen.length - 2 && tolerance > 0.0005) continue;
		check(Math.abs(time + duration - first - span) <= tolerance, "picture end");
	}
}
export function checkAudio(
	plan: Selection,
	trace: { sum: number; frames: number; rate?: number },
) {
	const source = plan.sound;
	if (!source) {
		check(trace.sum === 0, "extra sound");
		return;
	}
	const rate = trace.rate;
	check(!!rate, "missing sound");
	const start = Math.round(source.first * rate);
	const stop = Math.round(source.last * rate);
	check(
		Math.abs(stop - trace.frames) <= 1 &&
			Math.abs(trace.sum - (stop - start)) <= 1,
		"source audio frames",
	);
}
export async function inspect(
	file: Blob,
	plan: Selection,
	webm: boolean,
	signal: AbortSignal,
	rate?: number,
) {
	const input = new Input({
		// Streaming a multi-part result in Firefox can make a second copy of the whole file.
		source: new BlobSource(file, { useStreamReader: false }),
		formats: ALL_FORMATS,
	});
	const span = plan.end - plan.begin;
	try {
		const tracks = await input.getTracks();
		const video = await input.getPrimaryVideoTrack(),
			audio = await input.getPrimaryAudioTrack();
		check(
			tracks.length === Number(!!plan.video.length) + Number(!!plan.sound) &&
				!!video === !!plan.video.length &&
				!!audio === !!plan.sound,
			"tracks",
		);

		if (video) {
			const pictures = await read(video, signal);

			checkFrames(plan.video, stamps(pictures), webm ? 0.0011 : 0.0001);
		}
		if (audio) {
			const rows = await read(audio, signal);
			const encoded = limits(rows);

			if (webm) {
				const info = await input.getDurationFromMetadata();

				check(
					(await audio.getCodec()) === "opus" &&
						Math.abs(encoded.first) < 0.0011 &&
						encoded.gap <= 0.0011 &&
						encoded.overlap <= 0.0011 &&
						Math.abs(encoded.last + 0.02 - span) <= 0.02001,
					"opus range",
				);
				if (info !== null)
					check(info >= span - 0.0011 && info <= span + 0.02001, "clip span");
			} else {
				const edit = (await readMp4Presentation(file, signal)).get(audio.id);
				check(
					!!rate &&
						!!edit &&
						Math.abs(edit.begin) < 1 / rate &&
						Math.abs(edit.end - span) < 1.1 / rate,
					"audio window",
				);
				check(
					encoded.first < 0 &&
						encoded.last >= span - 1 / rate &&
						encoded.gap <= 1 / rate &&
						encoded.overlap <= 1 / rate,
					"aac range",
				);
			}
		}
		signal.throwIfAborted();
	} finally {
		input.dispose();
	}
}
