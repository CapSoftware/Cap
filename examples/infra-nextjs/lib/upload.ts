const PART_SIZE = 8 * 1024 * 1024;
const PARTS_AT_ONCE = 4;
const SIGN_AT_ONCE = 10;

type Session = { videoId: string; token: string; uploadUrl: string };
type Part = { partNumber: number; etag: string; size: number };

async function step<T>(
	session: Session,
	name: string,
	body: Record<string, unknown>,
): Promise<T> {
	for (let attempt = 1; ; attempt++) {
		const response = await fetch(`${session.uploadUrl}/${name}`, {
			method: "POST",
			headers: {
				Authorization: `Bearer ${session.token}`,
				"Content-Type": "application/json",
			},
			body: JSON.stringify({ videoId: session.videoId, ...body }),
		});
		const json = await response.json().catch(() => ({}));
		if (response.ok) return json as T;
		if (json.code !== "upload_token_expired" || attempt > 1) {
			throw new Error(json.message ?? `Upload failed (${response.status})`);
		}
		const renewed = await fetch(`/api/uploads/${session.videoId}/token`, {
			method: "POST",
		});
		if (!renewed.ok) throw new Error("Could not renew the upload");
		session.token = (await renewed.json()).token;
	}
}

function readDuration(file: File): Promise<Record<string, number>> {
	return new Promise((resolve) => {
		const probe = document.createElement("video");
		const done = (info: Record<string, number>) => {
			URL.revokeObjectURL(probe.src);
			resolve(info);
		};
		probe.preload = "metadata";
		probe.onloadedmetadata = () =>
			done(
				Number.isFinite(probe.duration) && probe.duration > 0
					? {
							durationInSecs: probe.duration,
							width: probe.videoWidth,
							height: probe.videoHeight,
						}
					: { durationInSecs: 1 },
			);
		probe.onerror = () => done({ durationInSecs: 1 });
		probe.src = URL.createObjectURL(file);
	});
}

function putPart(url: string, blob: Blob, onSent: (bytes: number) => void) {
	return new Promise<string>((resolve, reject) => {
		const request = new XMLHttpRequest();
		request.open("PUT", url);
		request.upload.onprogress = (event) => onSent(event.loaded);
		request.onload = () => {
			const etag = request.getResponseHeader("ETag");
			if (request.status === 200 && etag) resolve(etag);
			else reject(new Error(`Part upload failed (${request.status})`));
		};
		request.onerror = () => reject(new Error("Part upload failed"));
		request.send(blob);
	});
}

export async function uploadFile(
	file: File,
	session: Session,
	onProgress: (fraction: number) => void,
) {
	const info = await readDuration(file);
	const { uploadId } = await step<{ uploadId: string }>(session, "initiate", {
		contentType: file.type || "video/mp4",
		contentLength: file.size,
	});
	const partCount = Math.max(1, Math.ceil(file.size / PART_SIZE));
	const urls = new Map<number, string>();
	const sign = async (first: number) => {
		const last = Math.min(first + SIGN_AT_ONCE - 1, partCount);
		const partNumbers = Array.from(
			{ length: last - first + 1 },
			(_, i) => first + i,
		);
		const { parts } = await step<{
			parts: { partNumber: number; presignedUrl: string }[];
		}>(session, "presign-part", { uploadId, partNumbers });
		for (const part of parts) urls.set(part.partNumber, part.presignedUrl);
	};
	let signing: Promise<void> | null = null;
	const urlFor = async (partNumber: number) => {
		while (!urls.has(partNumber)) {
			signing ??= sign(partNumber).finally(() => {
				signing = null;
			});
			await signing;
		}
		return urls.get(partNumber) as string;
	};

	const sent = new Array<number>(partCount).fill(0);
	const report = () =>
		onProgress(sent.reduce((sum, bytes) => sum + bytes, 0) / file.size);
	const parts: Part[] = [];
	let next = 1;
	const worker = async () => {
		while (next <= partCount) {
			const partNumber = next++;
			const blob = file.slice(
				(partNumber - 1) * PART_SIZE,
				partNumber * PART_SIZE,
			);
			const send = async () =>
				putPart(await urlFor(partNumber), blob, (bytes) => {
					sent[partNumber - 1] = bytes;
					report();
				});
			const etag = await send().catch(() => {
				urls.delete(partNumber);
				return send();
			});
			parts.push({ partNumber, etag, size: blob.size });
		}
	};
	await Promise.all(
		Array.from({ length: Math.min(PARTS_AT_ONCE, partCount) }, worker),
	);
	parts.sort((a, b) => a.partNumber - b.partNumber);
	await step(session, "complete", { uploadId, parts, ...info });
	onProgress(1);
}
