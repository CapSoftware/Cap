export const MAX_UPLOAD_PROBE_BYTES = 512 * 1024;

export class UploadProbeError extends Error {
	constructor(
		message: string,
		readonly status: 400 | 408 | 413,
	) {
		super(message);
	}
}

export async function receiveUploadProbe(
	request: Request,
	timeoutMs = 5_000,
): Promise<number> {
	const declared = request.headers.get("content-length");
	if (declared !== null) {
		const size = Number(declared);
		if (!/^\d+$/.test(declared) || !Number.isSafeInteger(size)) {
			throw new UploadProbeError("Invalid Content-Length", 400);
		}
		if (size > MAX_UPLOAD_PROBE_BYTES) {
			throw new UploadProbeError("Probe payload is too large", 413);
		}
	}
	if (!request.body) throw new UploadProbeError("Probe body is required", 400);
	const reader = request.body.getReader();
	let timer: ReturnType<typeof setTimeout> | undefined;
	const deadline = new Promise<never>((_resolve, reject) => {
		timer = setTimeout(
			() => reject(new UploadProbeError("Probe timed out", 408)),
			timeoutMs,
		);
	});
	let received = 0;
	try {
		for (;;) {
			const chunk = await Promise.race([reader.read(), deadline]);
			if (chunk.done) break;
			received += chunk.value.byteLength;
			if (received > MAX_UPLOAD_PROBE_BYTES) {
				throw new UploadProbeError("Probe payload is too large", 413);
			}
		}
		if (received === 0) throw new UploadProbeError("Probe body is empty", 400);
		if (declared !== null && received !== Number(declared)) {
			throw new UploadProbeError("Probe body length mismatch", 400);
		}
		return received;
	} catch (error) {
		void reader.cancel().catch(() => {});
		throw error;
	} finally {
		clearTimeout(timer);
		reader.releaseLock();
	}
}
