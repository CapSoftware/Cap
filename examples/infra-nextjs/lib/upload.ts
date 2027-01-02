import { MAX_UPLOAD_BYTES } from "@/lib/limits";

const PART_SIZE = 8 * 1024 * 1024;
const PARTS_AT_ONCE = 6;
const SIGN_AT_ONCE = 10;

type Upload = {
	videoId: string;
	token: string;
	uploadUrl: string;
};

type UploadedPart = { partNumber: number; etag: string; size: number };

type VideoInfo = { durationInSecs: number; width?: number; height?: number };

export class UploadError extends Error {
	constructor(readonly code: string) {
		super(code);
	}
}

async function errorCode(response: Response) {
	const json = (await response.json().catch(() => null)) as {
		code?: string;
		error?: string;
	} | null;
	return json?.code ?? json?.error ?? `http_${response.status}`;
}

async function createUpload(name: string): Promise<Upload> {
	const response = await fetch("/api/uploads", {
		method: "POST",
		headers: { "Content-Type": "application/json" },
		body: JSON.stringify({ name }),
	});
	if (!response.ok) throw new UploadError(await errorCode(response));
	return response.json();
}

async function renewToken(upload: Upload) {
	const response = await fetch(
		`/api/uploads/${encodeURIComponent(upload.videoId)}/token`,
		{ method: "POST" },
	);
	if (!response.ok) throw new UploadError(await errorCode(response));
	upload.token = ((await response.json()) as { token: string }).token;
}

async function uploadStep<T>(upload: Upload, step: string, body: unknown) {
	for (let attempt = 1; ; attempt++) {
		const response = await fetch(`${upload.uploadUrl}/${step}`, {
			method: "POST",
			headers: {
				Authorization: `Bearer ${upload.token}`,
				"Content-Type": "application/json",
			},
			body: JSON.stringify(body),
		});
		if (response.ok) return (await response.json()) as T;
		const code = await errorCode(response);
		if (code !== "upload_token_expired" || attempt === 2) {
			throw new UploadError(code);
		}
		await renewToken(upload);
	}
}

function readVideoInfo(file: File) {
	return new Promise<VideoInfo>((resolve) => {
		const probe = document.createElement("video");
		const finish = (info: VideoInfo) => {
			URL.revokeObjectURL(probe.src);
			resolve(info);
		};
		probe.preload = "metadata";
		probe.onloadedmetadata = () =>
			finish(
				Number.isFinite(probe.duration) && probe.duration > 0
					? {
							durationInSecs: probe.duration,
							width: probe.videoWidth || undefined,
							height: probe.videoHeight || undefined,
						}
					: { durationInSecs: 1 },
			);
		probe.onerror = () => finish({ durationInSecs: 1 });
		probe.src = URL.createObjectURL(file);
	});
}

function putPart(
	url: string,
	blob: Blob,
	onSent: (bytes: number) => void,
	inFlight: Set<XMLHttpRequest>,
) {
	return new Promise<string>((resolve, reject) => {
		const request = new XMLHttpRequest();
		inFlight.add(request);
		request.onloadend = () => inFlight.delete(request);
		request.open("PUT", url);
		request.upload.onprogress = (event) => onSent(event.loaded);
		request.onload = () => {
			const etag = request.getResponseHeader("ETag");
			if (request.status === 200 && etag) resolve(etag);
			else reject(new UploadError(`part_failed_${request.status}`));
		};
		request.onerror = () => reject(new UploadError("part_failed"));
		request.onabort = () => reject(new UploadError("part_stopped"));
		request.send(blob);
	});
}

async function sendFile(
	file: File,
	upload: Upload,
	onProgress: (fraction: number) => void,
) {
	const info = await readVideoInfo(file);
	const { uploadId } = await uploadStep<{ uploadId: string }>(
		upload,
		"initiate",
		{ contentType: file.type || "video/mp4", contentLength: file.size },
	);

	const partCount = Math.max(1, Math.ceil(file.size / PART_SIZE));
	const urls = new Map<number, string>();
	const sign = async (first: number, last: number) => {
		const partNumbers: number[] = [];
		for (let number = first; number <= last; number++) partNumbers.push(number);
		const signed = await uploadStep<{
			parts: { partNumber: number; presignedUrl: string }[];
		}>(upload, "presign-part", { uploadId, partNumbers });
		for (const part of signed.parts)
			urls.set(part.partNumber, part.presignedUrl);
	};
	let signing: Promise<void> | null = null;
	const urlFor = async (partNumber: number) => {
		while (signing) await signing;
		if (!urls.has(partNumber)) {
			const last = Math.min(partNumber + SIGN_AT_ONCE - 1, partCount);
			signing = sign(partNumber, last).finally(() => {
				signing = null;
			});
			await signing;
		}
		const url = urls.get(partNumber);
		if (!url) throw new UploadError("part_not_signed");
		return url;
	};

	const sentBytes = new Array<number>(partCount).fill(0);
	const inFlight = new Set<XMLHttpRequest>();
	let failure: unknown = null;
	const sendPart = async (partNumber: number): Promise<UploadedPart> => {
		const start = (partNumber - 1) * PART_SIZE;
		const blob = file.slice(start, start + PART_SIZE);
		const put = (url: string) => {
			if (failure) throw failure;
			return putPart(
				url,
				blob,
				(sent) => {
					if (failure) return;
					sentBytes[partNumber - 1] = sent;
					onProgress(sentBytes.reduce((a, b) => a + b, 0) / file.size);
				},
				inFlight,
			);
		};
		const etag = await put(await urlFor(partNumber)).catch(async (error) => {
			if (failure) throw error;
			urls.delete(partNumber);
			return put(await urlFor(partNumber));
		});
		return { partNumber, etag, size: blob.size };
	};

	const parts: UploadedPart[] = [];
	let nextPart = 1;
	const worker = async () => {
		try {
			while (!failure && nextPart <= partCount) {
				parts.push(await sendPart(nextPart++));
			}
		} catch (error) {
			if (!failure) {
				failure = error;
				for (const request of inFlight) request.abort();
			}
		}
	};
	await Promise.allSettled(
		Array.from({ length: Math.min(PARTS_AT_ONCE, partCount) }, worker),
	);
	if (failure) throw failure;

	parts.sort((a, b) => a.partNumber - b.partNumber);
	await uploadStep(upload, "complete", { uploadId, parts, ...info });
}

export async function uploadVideo(
	file: File,
	onProgress: (fraction: number) => void,
) {
	if (file.size > MAX_UPLOAD_BYTES) throw new UploadError("file_too_large");
	const upload = await createUpload(file.name);
	let furthest = 0;
	await sendFile(file, upload, (fraction) => {
		furthest = Math.max(furthest, Math.min(fraction, 1));
		onProgress(furthest);
	});
	return upload.videoId;
}
