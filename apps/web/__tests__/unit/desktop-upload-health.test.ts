import { describe, expect, test } from "bun:test";
import {
	MAX_UPLOAD_PROBE_BYTES,
	receiveUploadProbe,
	UploadProbeError,
} from "../../app/api/desktop/[...route]/upload-health";

function request(chunks: Uint8Array[], headers?: HeadersInit) {
	return new Request("http://fixture.invalid/upload-health", {
		method: "POST",
		headers,
		body: new ReadableStream({
			start(controller) {
				for (const chunk of chunks) controller.enqueue(chunk);
				controller.close();
			},
		}),
	});
}

describe("bounded desktop upload probe", () => {
	test("counts streamed bytes, not only the declared size", async () => {
		expect(
			await receiveUploadProbe(
				request([new Uint8Array(10), new Uint8Array(20)]),
			),
		).toBe(30);
	});

	test("accepts a matching length across multiple chunks", async () => {
		expect(
			await receiveUploadProbe(
				request([new Uint8Array(10), new Uint8Array(20)], {
					"content-length": "30",
				}),
			),
		).toBe(30);
	});

	test("rejects truncated and underdeclared streams", async () => {
		for (const length of ["29", "31"]) {
			await expect(
				receiveUploadProbe(
					request([new Uint8Array(10), new Uint8Array(20)], {
						"content-length": length,
					}),
				),
			).rejects.toMatchObject({ status: 400 });
		}
	});

	test("enforces its limit without Content-Length", async () => {
		await expect(
			receiveUploadProbe(request([new Uint8Array(MAX_UPLOAD_PROBE_BYTES + 1)])),
		).rejects.toMatchObject({ status: 413 });
	});

	test("rejects oversized declarations before reading", async () => {
		await expect(
			receiveUploadProbe(
				request([], { "content-length": String(MAX_UPLOAD_PROBE_BYTES + 1) }),
			),
		).rejects.toMatchObject({ status: 413 });
	});

	test("rejects empty streams", async () => {
		await expect(receiveUploadProbe(request([]))).rejects.toBeInstanceOf(
			UploadProbeError,
		);
	});

	test("bounds a stalled read and cancels it", async () => {
		let cancelled = false;
		const stalled = new Request("http://fixture.invalid/upload-health", {
			method: "POST",
			body: new ReadableStream({
				cancel() {
					cancelled = true;
				},
			}),
		});
		await expect(receiveUploadProbe(stalled, 10)).rejects.toMatchObject({
			status: 408,
		});
		expect(cancelled).toBe(true);
	});
});
