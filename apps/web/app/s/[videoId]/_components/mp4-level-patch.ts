export const AVC_LEVEL_IOS_HARDWARE_CEILING = 0x34;
export const AVC_LEVEL_MOBILE_SAFE_TARGET = 0x2a;
export const AVC_LEVEL_PATCH_MAX_BYTES = 50 * 1024 * 1024;

const AVCC_FOURCC_A = 0x61;
const AVCC_FOURCC_V = 0x76;
const AVCC_FOURCC_C = 0x63;
const AVCC_FOURCC_UPPER_C = 0x43;

// The player only reads this after a source fails on iOS, so the range stays
// wide enough to reach the video track's avcC behind a long audio track.
const AVC_PROBE_RANGE_BYTES = 256 * 1024;
const AVC_LEVEL_5_2_MAX_FRAME_MACROBLOCKS = 36_864;
const AVC_SAMPLE_ENTRY_TO_AVCC_BYTES = 86;

export type Mp4AvcLevelPatchPlan = {
	offsets: number[];
	originalLevel: number | null;
};

export function findMp4AvcLevelPatchOffsets(
	bytes: Uint8Array,
	options?: {
		maxAllowedLevel?: number;
	},
): Mp4AvcLevelPatchPlan {
	const maxAllowed = options?.maxAllowedLevel ?? AVC_LEVEL_IOS_HARDWARE_CEILING;
	const offsets = new Set<number>();
	let firstObservedLevel: number | null = null;

	for (let i = 0; i + 16 < bytes.length; i++) {
		if (
			bytes[i] !== AVCC_FOURCC_A ||
			bytes[i + 1] !== AVCC_FOURCC_V ||
			bytes[i + 2] !== AVCC_FOURCC_C ||
			bytes[i + 3] !== AVCC_FOURCC_UPPER_C
		) {
			continue;
		}

		const payloadStart = i + 4;
		const levelIndicationOffset = payloadStart + 3;

		if (levelIndicationOffset >= bytes.length) continue;

		if (bytes[payloadStart] !== 0x01) continue;

		const observed = bytes[levelIndicationOffset];
		if (observed === undefined) continue;
		if (firstObservedLevel === null) firstObservedLevel = observed;

		if (observed <= maxAllowed) {
			continue;
		}

		offsets.add(levelIndicationOffset);

		const numSpsByte = bytes[payloadStart + 5];
		if (numSpsByte === undefined) continue;
		const numSps = numSpsByte & 0x1f;
		let cursor = payloadStart + 6;

		for (let s = 0; s < numSps && cursor + 2 <= bytes.length; s++) {
			const hiByte = bytes[cursor];
			const loByte = bytes[cursor + 1];
			if (hiByte === undefined || loByte === undefined) break;
			const spsLen = (hiByte << 8) | loByte;
			cursor += 2;
			if (spsLen < 4 || cursor + spsLen > bytes.length) break;

			const spsLevelIdc = cursor + 3;
			const spsLevelByte = bytes[spsLevelIdc];
			if (spsLevelByte !== undefined && spsLevelByte > maxAllowed) {
				offsets.add(spsLevelIdc);
			}

			cursor += spsLen;
		}
	}

	return {
		offsets: [...offsets].sort((a, b) => a - b),
		originalLevel: firstObservedLevel,
	};
}

export type PatchMp4AvcLevelResult = {
	patched: boolean;
	originalLevel: number | null;
};

export function patchMp4AvcLevel(
	bytes: Uint8Array,
	options?: {
		maxAllowedLevel?: number;
		targetLevel?: number;
	},
): PatchMp4AvcLevelResult {
	const target = options?.targetLevel ?? AVC_LEVEL_MOBILE_SAFE_TARGET;
	const plan = findMp4AvcLevelPatchOffsets(bytes, {
		maxAllowedLevel: options?.maxAllowedLevel,
	});

	for (const offset of plan.offsets) {
		bytes[offset] = target;
	}

	return {
		patched: plan.offsets.length > 0,
		originalLevel: plan.originalLevel,
	};
}

export type Mp4AvcProbe = {
	level: number;
	width: number | null;
	height: number | null;
	totalBytes?: number;
	patchOffsets?: number[];
};

function readUint16(bytes: Uint8Array, offset: number): number | null {
	const hi = bytes[offset];
	const lo = bytes[offset + 1];
	if (hi === undefined || lo === undefined) return null;
	return (hi << 8) | lo;
}

function readSampleEntrySize(
	bytes: Uint8Array,
	avcCOffset: number,
): { width: number; height: number } | null {
	const entry = avcCOffset - AVC_SAMPLE_ENTRY_TO_AVCC_BYTES;
	if (entry < 0) return null;
	const isAvcEntry =
		bytes[entry] === AVCC_FOURCC_A &&
		bytes[entry + 1] === AVCC_FOURCC_V &&
		bytes[entry + 2] === AVCC_FOURCC_C &&
		(bytes[entry + 3] === 0x31 || bytes[entry + 3] === 0x33);
	if (!isAvcEntry) return null;
	const width = readUint16(bytes, entry + 28);
	const height = readUint16(bytes, entry + 30);
	if (!width || !height) return null;
	return { width, height };
}

export function readAvcFromMp4Prefix(bytes: Uint8Array): Mp4AvcProbe | null {
	for (let i = 0; i + 8 < bytes.length; i++) {
		if (
			bytes[i] === AVCC_FOURCC_A &&
			bytes[i + 1] === AVCC_FOURCC_V &&
			bytes[i + 2] === AVCC_FOURCC_C &&
			bytes[i + 3] === AVCC_FOURCC_UPPER_C &&
			bytes[i + 4] === 0x01
		) {
			const levelByte = bytes[i + 4 + 3];
			if (typeof levelByte !== "number") return null;
			const size = readSampleEntrySize(bytes, i);
			return {
				level: levelByte,
				width: size?.width ?? null,
				height: size?.height ?? null,
			};
		}
	}
	return null;
}

export function readAvcLevelFromMp4Prefix(bytes: Uint8Array): number | null {
	return readAvcFromMp4Prefix(bytes)?.level ?? null;
}

// The rewrite exists for streams labelled above level 5.2 whose frames fit it
// (WebCodecs wrote 6.2 for 1080p). A frame larger than level 5.2 allows is not
// mislabelled, so patching it would only defer the decode failure.
export function shouldPatchAvcLevelForIos(
	probe: Mp4AvcProbe | null,
): probe is Mp4AvcProbe {
	if (!probe || probe.level <= AVC_LEVEL_IOS_HARDWARE_CEILING) return false;
	if (probe.width === null || probe.height === null) return true;
	const macroblocks =
		Math.ceil(probe.width / 16) * Math.ceil(probe.height / 16);
	return macroblocks <= AVC_LEVEL_5_2_MAX_FRAME_MACROBLOCKS;
}

export function isIosSafari(userAgent: string | undefined): boolean {
	if (!userAgent) return false;
	const ua = userAgent.toLowerCase();
	const isAppleMobile = /(iphone|ipod|ipad)/.test(ua);
	if (isAppleMobile) return true;

	if (typeof navigator === "undefined") return false;

	const navWithTouch = navigator as Navigator & { maxTouchPoints?: number };
	const maxTouch =
		typeof navWithTouch.maxTouchPoints === "number"
			? navWithTouch.maxTouchPoints
			: 0;

	return (
		maxTouch > 1 &&
		/macintosh/.test(ua) &&
		/safari/.test(ua) &&
		!/chrome|chromium|edg|opr|firefox/.test(ua)
	);
}

type ProbeAvcOptions = {
	fetchImpl?: typeof fetch;
	signal?: AbortSignal;
	rangeBytes?: number;
};

export async function probeAvcLevelFromUrl(
	url: string,
	options?: ProbeAvcOptions,
): Promise<number | null> {
	return (await probeAvcFromUrl(url, options))?.level ?? null;
}

function readTotalBytes(response: Response): number | null {
	const contentRange = response.headers.get("content-range");
	const total = contentRange?.match(/\/(\d+)\s*$/)?.[1];
	if (total) {
		const parsed = Number(total);
		if (Number.isFinite(parsed)) return parsed;
	}
	const contentLength = response.headers.get("content-length");
	if (contentLength) {
		const parsed = Number(contentLength);
		if (Number.isFinite(parsed)) return parsed;
	}
	return null;
}

async function readResponsePrefix(
	response: Response,
	maxBytes: number,
): Promise<Uint8Array> {
	if (!response.body) return new Uint8Array();

	const reader = response.body.getReader();
	const chunks: Uint8Array[] = [];
	let total = 0;

	try {
		while (total < maxBytes) {
			const { done, value } = await reader.read();
			if (done) break;
			if (!value) continue;
			const remaining = maxBytes - total;
			const chunk =
				value.byteLength > remaining ? value.slice(0, remaining) : value;
			chunks.push(chunk);
			total += chunk.byteLength;
			if (value.byteLength > remaining) break;
		}
	} finally {
		await reader.cancel().catch(() => undefined);
		reader.releaseLock();
	}

	const bytes = new Uint8Array(total);
	let offset = 0;
	for (const chunk of chunks) {
		bytes.set(chunk, offset);
		offset += chunk.byteLength;
	}
	return bytes;
}

export async function probeAvcFromUrl(
	url: string,
	options?: ProbeAvcOptions,
): Promise<Mp4AvcProbe | null> {
	const fetchImpl = options?.fetchImpl ?? fetch;
	const rangeBytes = options?.rangeBytes ?? AVC_PROBE_RANGE_BYTES;
	const rangeEnd = rangeBytes - 1;

	try {
		const response = await fetchImpl(url, {
			headers: { Range: `bytes=0-${rangeEnd}` },
			signal: options?.signal,
		});

		if (!response.ok && response.status !== 206) {
			return null;
		}

		const prefix = await readResponsePrefix(response, rangeBytes);
		const probe = readAvcFromMp4Prefix(prefix);
		if (!probe) return null;

		const totalBytes = readTotalBytes(response);
		if (totalBytes !== null) probe.totalBytes = totalBytes;
		if (shouldPatchAvcLevelForIos(probe)) {
			const plan = findMp4AvcLevelPatchOffsets(prefix);
			if (plan.offsets.length > 0) probe.patchOffsets = plan.offsets;
		}
		return probe;
	} catch {
		return null;
	}
}

export type PatchedMp4Blob = {
	objectUrl: string;
	size: number;
	patched: boolean;
	originalLevel: number | null;
};

function createLevelPatchTransform(
	patchOffsets: number[],
	targetLevel: number,
	maxBytes: number,
): TransformStream<Uint8Array, Uint8Array> {
	const offsets = [...new Set(patchOffsets)].sort((a, b) => a - b);
	let position = 0;
	let patchIndex = 0;

	return new TransformStream<Uint8Array, Uint8Array>({
		transform(chunk, controller) {
			if (position + chunk.byteLength > maxBytes) {
				throw new Error("MP4 exceeds the iOS patch size limit");
			}

			const end = position + chunk.byteLength;
			while (patchIndex < offsets.length) {
				const patchOffset = offsets[patchIndex];
				if (patchOffset === undefined || patchOffset >= end) break;
				if (patchOffset >= position) {
					chunk[patchOffset - position] = targetLevel;
				}
				patchIndex += 1;
			}

			position = end;
			controller.enqueue(chunk);
		},
	});
}

export async function createLevelPatchedMp4ObjectUrl(
	url: string,
	options?: {
		fetchImpl?: typeof fetch;
		signal?: AbortSignal;
		maxAllowedLevel?: number;
		targetLevel?: number;
		maxBytes?: number;
		probe?: Mp4AvcProbe | null;
	},
): Promise<PatchedMp4Blob | null> {
	const fetchImpl = options?.fetchImpl ?? fetch;
	const maxBytes = options?.maxBytes ?? AVC_LEVEL_PATCH_MAX_BYTES;

	try {
		const probe =
			options?.probe !== undefined
				? options.probe
				: await probeAvcFromUrl(url, {
						fetchImpl,
						signal: options?.signal,
					});
		if (!shouldPatchAvcLevelForIos(probe) || !probe.patchOffsets?.length) {
			return null;
		}
		if (probe.totalBytes !== undefined && probe.totalBytes > maxBytes) {
			return null;
		}

		const response = await fetchImpl(url, { signal: options?.signal });
		if (!response.ok) return null;

		const contentLength = Number(response.headers.get("content-length"));
		if (Number.isFinite(contentLength) && contentLength > maxBytes) {
			await response.body?.cancel().catch(() => undefined);
			return null;
		}
		if (!response.body) return null;

		const patchedStream = response.body.pipeThrough(
			createLevelPatchTransform(
				probe.patchOffsets,
				options?.targetLevel ?? AVC_LEVEL_MOBILE_SAFE_TARGET,
				maxBytes,
			),
		);
		const streamedBlob = await new Response(patchedStream).blob();
		const contentType = response.headers.get("content-type") ?? "video/mp4";
		const blob =
			streamedBlob.type === contentType
				? streamedBlob
				: new Blob([streamedBlob], { type: contentType });

		return {
			objectUrl: URL.createObjectURL(blob),
			size: blob.size,
			patched: true,
			originalLevel: probe.level,
		};
	} catch {
		return null;
	}
}
