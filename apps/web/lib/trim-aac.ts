import { children, readBoxHeader } from "./fragmented-mp4-duration";

// WebCodecs exposes no encoder delay. Correlate two known pulses in a
// separate stream, never the person's audio. The two offsets must agree.
export async function measureAacDelay(
	numberOfChannels: number,
	signal: AbortSignal,
) {
	signal.throwIfAborted();
	const sampleRate = 48000;
	const params = {
		codec: "mp4a.40.2",
		sampleRate,
		numberOfChannels,
		bitrate: 192000,
	};
	if (
		typeof AudioDecoder === "undefined" ||
		!(await AudioEncoder.isConfigSupported(params)).supported
	)
		throw Error("No AAC");
	let seed = 777;
	const at = 2048;
	const N = 24576,
		marker = new Float32Array(768);
	for (let i = 0; i < marker.length; i++) {
		seed = (Math.imul(1664525, seed) + 1013904223) >>> 0;
		marker[i] = (seed / 0x80000000 - 1) * 0.75;
	}
	const probe = new Float32Array(N * numberOfChannels);
	for (const plus of [0, 12288])
		for (let k = 0; k < numberOfChannels; k++)
			probe.set(marker, at + k * N + plus);
	const chunks: EncodedAudioChunk[] = [],
		pcm: Float32Array[] = [];
	let config: AudioDecoderConfig | undefined;
	const onError = () => {
		failed = true;
	};
	let failed = false;
	const enc = new AudioEncoder({
		output(chunk, meta) {
			config = meta?.decoderConfig ?? config;
			chunks.push(chunk);
		},
		error: onError,
	});
	let dec: AudioDecoder | undefined;
	const close = () => {
		if (enc.state !== "closed") enc.close();
		if (dec && dec.state !== "closed") dec.close();
	};
	signal.addEventListener("abort", close, { once: true });
	try {
		signal.throwIfAborted();
		enc.configure(params);
		for (let s = 0; s < N; s += 1024) {
			const size = Math.min(1024, N - s);
			const packet = new Float32Array(size * numberOfChannels);
			for (let k = 0; k < numberOfChannels; k++)
				packet.set(probe.subarray(k * N + s, k * N + s + size), size * k);
			const au = new AudioData({
				format: "f32-planar",
				sampleRate,
				numberOfChannels,
				numberOfFrames: size,
				timestamp: Math.round((1e6 * s) / sampleRate),
				data: packet,
			});
			try {
				enc.encode(au);
			} finally {
				au.close();
			}
		}
		await enc.flush();
		signal.throwIfAborted();
		if (failed || !config) throw Error("AAC encoder unavailable");
		dec = new AudioDecoder({
			output(x) {
				const p = new Float32Array(x.numberOfFrames);
				x.copyTo(p, { planeIndex: 0, format: "f32-planar" });
				pcm.push(p);

				x.close();
			},
			error: onError,
		});
		// Some encoders give AudioDecoder an extended descriptor it cannot
		// consume. The two-byte AAC-LC config describes the same 48 kHz layout.
		if (config.description && config.description.byteLength > 4)
			config = {
				...config,
				description: new Uint8Array([17, 128 + 8 * numberOfChannels]),
			};
		dec.configure(config);
		for (const c of chunks) dec.decode(c);
		await dec.flush();
		if (failed) throw Error("AAC decoder unavailable");
		signal.throwIfAborted();
		const x = new Float32Array(pcm.reduce((n, p) => n + p.length, 0));
		let offset = 0;
		for (const p of pcm) {
			x.set(p, offset);
			offset += p.length;
		}
		function delay(where: number) {
			let best = -1,
				lag = 0;
			for (
				let i = 0;
				i < Math.min(8192, x.length - where - marker.length);
				i++
			) {
				let v = 0;
				for (let k = 0; k < marker.length; k++)
					v += (x[where + i + k] ?? 0) * (marker[k] ?? 0);
				if (v > best) {
					best = v;
					lag = i;
				}
			}
			if (best < 0.35 * marker.reduce((power, z) => power + z * z, 0))
				throw Error("No AAC marker");
			return lag;
		}
		const start = delay(at);
		if (start !== delay(at + 12288)) throw Error("Variable AAC delay");
		return { start, rate: sampleRate };
	} finally {
		signal.removeEventListener("abort", close);
		close();
	}
}

type Box = ReturnType<typeof children>[number];
type Lead = { rate: number; start: number };
// Trim's muxer writes moov last. Change only its timing and roll groups so
// the encoded media stays in the original blocks, at the same offsets.
export async function trimAacDelay(blob: Blob, span: number, mark: Lead) {
	const find = (list: Box[], key: string) => {
		const x = list.filter((z) => z.type === key);
		if (x.length !== 1) throw Error(`no single ${key}`);
		const only = x[0];
		if (!only) throw Error("Missing box");
		return only;
	};
	let cursor = 0,
		last: number | undefined;
	for (let i = 0; i < 64 && cursor < blob.size; i++) {
		last = cursor;
		const { size: len } = readBoxHeader(
			new Uint8Array(await blob.slice(cursor, cursor + 16).arrayBuffer()),
			0,
		);
		if (len < 8 || len > blob.size - cursor) throw Error("box");
		cursor += len;
	}
	if (cursor !== blob.size || !last || blob.size - last > 64000000)
		throw Error("no final metadata");
	const a = new Uint8Array(await blob.slice(last).arrayBuffer()),
		v = new DataView(a.buffer);
	const at = (i: number) => v.getUint32(i);
	const set = (i: number, t: number) => v.setUint32(i, t);
	const moov = find(
		children(a, { contentStart: 0, end: a.byteLength }),
		"moov",
	);
	if (moov.start !== 0 || a.byteLength !== moov.end)
		throw Error("not trailing moov");
	const parts = children(a, moov);
	const meta = (list: Box[], k: string) => {
		const b = find(list, k).contentStart;
		const o = b + (a[b] === 0 ? 12 : 20);
		return { scale: at(o), time: o + (k === "tkhd" ? 8 : 4), wide: a[b] === 1 };
	};
	const mv = meta(parts, "mvhd"),
		duration = Math.round(mv.scale * span);
	for (const t of parts.filter((e) => e.type === "trak")) {
		const p = children(a, t),
			media = children(a, find(p, "mdia"));
		if (at(find(media, "hdlr").contentStart + 8) !== 0x736f756e) continue;
		const m = meta(media, "mdhd"),
			key = meta(p, "tkhd");
		const coded = m.wide ? Number(v.getBigUint64(m.time)) : at(m.time);
		const wanted = Math.round(span * m.scale),
			skip = mark.start;
		if (
			m.scale !== mark.rate ||
			coded < skip + wanted ||
			!Number.isSafeInteger(coded) ||
			duration > 4294967295
		)
			throw Error(`audio coverage ${[m.scale, coded, wanted, skip]}`);
		const old = p.find((e) => e.type === "edts");
		const tk = find(p, "tkhd").end;
		if (old && old.start !== tk) throw Error("edit order");
		// One normal-rate edit skips the measured AAC delay and our leading silence.
		const edit = new Uint8Array(36),
			dst = new DataView(edit.buffer);
		[36, 0x65647473, 28, 0x656c7374, 0, 1, duration, skip, 65536].forEach(
			(x, i) => {
				dst.setUint32(i * 4, x);
			},
		);
		const next = old?.end ?? tk,
			diff = 36 - (next - tk);
		for (const idx of [moov.start, t.start]) set(idx, at(idx) + diff);
		for (const obj of [mv, key])
			obj.wide
				? v.setBigUint64(obj.time, BigInt(duration))
				: set(obj.time, duration);
		const mdia = find(p, "mdia"),
			minf = find(children(a, mdia), "minf"),
			stbl = find(children(a, minf), "stbl");
		const list = children(a, stbl);
		const count = at(find(list, "stsz").contentStart + 8);
		if (list.some((z) => z.type === "sgpd" || z.type === "sbgp"))
			throw Error("existing groups");
		// Mark each AAC packet with a one-packet roll distance (sgpd + sbgp).
		const roll = new Uint8Array(54);
		const groups = new DataView(roll.buffer);
		[26, 0x73677064, 1 << 24, 0x726f6c6c, 2, 1].forEach((value, i) => {
			groups.setUint32(i * 4, value);
		});
		groups.setInt16(24, -1);
		[28, 0x73626770, 0, 0x726f6c6c, 1, count, 1].forEach((value, i) => {
			groups.setUint32(26 + i * 4, value);
		});
		for (const obj of [moov, t, mdia, minf, stbl])
			set(obj.start, at(obj.start) + roll.length);
		return new Blob(
			[
				blob.slice(0, last),
				a.subarray(0, tk),
				edit,
				a.subarray(next, stbl.end),
				roll,
				a.subarray(stbl.end),
			],
			{ type: blob.type },
		);
	}
	throw Error("track");
}
