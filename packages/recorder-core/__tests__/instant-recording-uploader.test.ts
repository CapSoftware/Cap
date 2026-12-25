import { createHash } from "node:crypto";
import { once } from "node:events";
import { createServer, type ServerResponse } from "node:http";
import { json } from "node:stream/consumers";
import {
	InstantRecordingUploader,
	MultipartCompletionUncertainError,
} from "@cap/recorder-core/instant-mp4-uploader";
import type { VideoId } from "@cap/recorder-core/recorder-types";
import {
	afterEach,
	beforeEach,
	describe,
	expect,
	it,
	onTestFinished,
	vi,
} from "vitest";

const STREAMED_PART_BYTES = 5 * 1024 * 1024;
const DRIVE_PART_BYTES = 16 * 1024 * 1024;
const OVERFLOW_PART_BYTES = 129 * 1024 * 1024;
const FINALIZED_BLOB_BYTES = 129 * 1024 * 1024;

type UploadOutcome =
	| { type: "success"; etag?: string; status?: number }
	| { type: "network-error" }
	| { type: "pending"; onSend?: () => void };

class MockXMLHttpRequest {
	static outcomes: UploadOutcome[] = [];
	static abortedCount = 0;
	static recordedHeaders: Array<Map<string, string>> = [];
	static recordedParts: Blob[] = [];

	upload = {
		onprogress: null as ((event: ProgressEvent<EventTarget>) => void) | null,
	};
	onload: (() => void) | null = null;
	onerror: (() => void) | null = null;
	onabort: (() => void) | null = null;
	ontimeout: (() => void) | null = null;
	status = 0;
	statusText = "";
	timeout = 0;
	private headers = new Map<string, string>();
	private completed = false;

	static setOutcomes(outcomes: UploadOutcome[]) {
		MockXMLHttpRequest.outcomes = [...outcomes];
		MockXMLHttpRequest.abortedCount = 0;
		MockXMLHttpRequest.recordedHeaders = [];
		MockXMLHttpRequest.recordedParts = [];
	}

	open() {}

	setRequestHeader(name: string, value: string) {
		this.headers.set(name.toLowerCase(), value);
	}

	getResponseHeader(name: string) {
		return this.headers.get(name.toLowerCase()) ?? null;
	}

	send(part: Blob) {
		MockXMLHttpRequest.recordedHeaders.push(new Map(this.headers));
		MockXMLHttpRequest.recordedParts.push(part);

		const outcome = MockXMLHttpRequest.outcomes.shift();
		if (!outcome) {
			throw new Error("Missing upload outcome");
		}

		this.upload.onprogress?.({
			lengthComputable: true,
			loaded: part.size,
			total: part.size,
		} as ProgressEvent<EventTarget>);

		if (outcome.type === "pending") {
			outcome.onSend?.();
			return;
		}

		if (outcome.type === "network-error") {
			this.completed = true;
			this.onerror?.();
			return;
		}

		this.completed = true;
		this.status = outcome.status ?? 200;
		this.statusText = this.status === 308 ? "Resume Incomplete" : "OK";
		if (outcome.etag) this.headers.set("etag", `"${outcome.etag}"`);
		this.onload?.();
	}

	abort() {
		if (this.completed) {
			return;
		}

		this.completed = true;
		MockXMLHttpRequest.abortedCount += 1;
		this.onabort?.();
	}
}

const makeJsonResponse = (body: unknown) =>
	new Response(JSON.stringify(body), {
		status: 200,
		headers: { "Content-Type": "application/json" },
	});

const makeBlob = (size: number, type: string) =>
	new Blob([new Uint8Array(size)], { type });
const videoId = "video-123" as VideoId;

describe("InstantRecordingUploader", () => {
	beforeEach(() => {
		vi.stubGlobal("window", globalThis as typeof globalThis & Window);
		vi.stubGlobal(
			"XMLHttpRequest",
			MockXMLHttpRequest as unknown as typeof XMLHttpRequest,
		);
	});

	afterEach(() => {
		vi.unstubAllGlobals();
		vi.useRealTimers();
	});

	it.each([
		[
			STREAMED_PART_BYTES + 128,
			STREAMED_PART_BYTES + 333,
			11 * 1024 * 1024 + 777,
		],
		[STREAMED_PART_BYTES - 100, 100, STREAMED_PART_BYTES],
		[123, 456],
	])(
		"preserves bytes while aligning variable capture chunks %j for R2",
		async (...sizes) => {
			const chunks = sizes.map(
				(size, index) =>
					new Blob([new Uint8Array(size).fill(index + 1)], {
						type: "video/webm",
					}),
			);
			const totalBytes = sizes.reduce((total, size) => total + size, 0);
			const expectedSizes = Array.from(
				{ length: Math.ceil(totalBytes / STREAMED_PART_BYTES) },
				(_, index) =>
					Math.min(
						STREAMED_PART_BYTES,
						totalBytes - index * STREAMED_PART_BYTES,
					),
			);
			let completedParts: unknown;
			vi.stubGlobal(
				"fetch",
				vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
					const body = JSON.parse(String(init?.body));
					if (input.toString().endsWith("/presign-part")) {
						return makeJsonResponse({
							presignedUrl: `https://uploads.example/part-${body.partNumber}`,
						});
					}
					expect(input.toString()).toBe("/api/upload/multipart/complete");
					completedParts = body.parts;
					return makeJsonResponse({ success: true });
				}),
			);
			MockXMLHttpRequest.setOutcomes(
				expectedSizes.map((_, index) => ({
					type: "success",
					etag: `etag-${index + 1}`,
				})),
			);
			const uploader = new InstantRecordingUploader({
				videoId,
				uploadId: "upload-r2",
				provider: "s3",
				mimeType: "video/webm",
				subpath: "raw-upload.webm",
				setUploadStatus: vi.fn(),
				sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
			});
			let recordedBytes = 0;
			for (const chunk of chunks) {
				recordedBytes += chunk.size;
				uploader.handleChunk(chunk, recordedBytes);
			}
			await uploader.finalize({
				durationSeconds: 50 * 60,
				subpath: "raw-upload.webm",
			});
			expect(completedParts).toEqual(
				expectedSizes.map((size, index) => ({
					partNumber: index + 1,
					etag: `etag-${index + 1}`,
					size,
				})),
			);
			expect(MockXMLHttpRequest.recordedParts.map((part) => part.size)).toEqual(
				expectedSizes,
			);
			const digest = async (parts: Blob[]) =>
				createHash("sha256")
					.update(new Uint8Array(await new Blob(parts).arrayBuffer()))
					.digest("hex");
			expect(await digest(MockXMLHttpRequest.recordedParts)).toBe(
				await digest(chunks),
			);
		},
	);

	it("uploads streamed chunks and completes multipart with the raw subpath", async () => {
		const fetchMock = vi.fn(
			async (input: RequestInfo | URL, init?: RequestInit) => {
				const url = input.toString();
				const body = init?.body ? JSON.parse(init.body as string) : null;

				if (url === "/api/upload/multipart/presign-part") {
					expect(body).toMatchObject({
						videoId,
						uploadId: "upload-123",
						partNumber: 1,
						subpath: "raw-upload.webm",
					});
					return makeJsonResponse({
						presignedUrl: "https://uploads.example/part-1",
					});
				}

				if (url === "/api/upload/multipart/complete") {
					expect(body).toMatchObject({
						videoId,
						uploadId: "upload-123",
						subpath: "raw-upload.webm",
						durationInSecs: 12,
						width: 1920,
						height: 1080,
					});
					expect(body.parts).toHaveLength(1);
					expect(body.parts[0]).toMatchObject({
						partNumber: 1,
						etag: "etag-1",
					});
					return makeJsonResponse({ success: true });
				}

				throw new Error(`Unexpected fetch call: ${url}`);
			},
		);

		vi.stubGlobal("fetch", fetchMock);
		MockXMLHttpRequest.setOutcomes([{ type: "success", etag: "etag-1" }]);

		const setUploadStatus = vi.fn();
		const sendProgressUpdate = vi.fn().mockResolvedValue(undefined);
		const onChunkStateChange = vi.fn();

		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "upload-123",
			mimeType: "video/webm;codecs=vp9,opus",
			subpath: "raw-upload.webm",
			setUploadStatus,
			sendProgressUpdate,
			onChunkStateChange,
		});

		const chunk = makeBlob(STREAMED_PART_BYTES, "video/webm;codecs=vp9,opus");
		uploader.handleChunk(chunk, chunk.size);

		await uploader.finalize({
			durationSeconds: 12,
			width: 1920,
			height: 1080,
			subpath: "raw-upload.webm",
		});

		expect(fetchMock).toHaveBeenCalledTimes(2);
		expect(sendProgressUpdate).toHaveBeenLastCalledWith(chunk.size, chunk.size);
		expect(setUploadStatus).toHaveBeenLastCalledWith(
			expect.objectContaining({
				status: "uploadingVideo",
				capId: videoId,
				progress: 100,
			}),
		);
		expect(onChunkStateChange).toHaveBeenLastCalledWith([
			expect.objectContaining({
				partNumber: 1,
				status: "complete",
			}),
		]);
		expect(MockXMLHttpRequest.recordedHeaders[0]?.has("content-type")).toBe(
			false,
		);
	});

	it("normalizes multipart initiate content type before creating the upload", async () => {
		const fetchMock = vi.fn(
			async (input: RequestInfo | URL, init?: RequestInit) => {
				const url = input.toString();
				const body = init?.body ? JSON.parse(init.body as string) : null;

				if (url === "/api/upload/multipart/initiate") {
					expect(body).toMatchObject({
						videoId,
						contentType: "video/webm",
						subpath: "raw-upload.webm",
					});
					return makeJsonResponse({ uploadId: "upload-123" });
				}

				throw new Error(`Unexpected fetch call: ${url}`);
			},
		);

		vi.stubGlobal("fetch", fetchMock);

		const { initiateMultipartUpload } = await import(
			"@cap/recorder-core/instant-mp4-uploader"
		);

		await expect(
			initiateMultipartUpload({
				videoId,
				contentType: "video/webm;codecs=vp9,opus",
				subpath: "raw-upload.webm",
			}),
		).resolves.toEqual({ uploadId: "upload-123", provider: "s3" });
	});

	it("uses aligned sequential resumable parts for Google Drive uploads", async () => {
		const totalBytes = DRIVE_PART_BYTES + 4 * 1024 * 1024;
		const fetchMock = vi.fn(
			async (input: RequestInfo | URL, init?: RequestInit) => {
				const url = input.toString();
				const body = init?.body ? JSON.parse(init.body as string) : null;

				if (url === "/api/upload/multipart/presign-part") {
					return makeJsonResponse({
						presignedUrl: `https://www.googleapis.com/upload/drive/v3/files/session-${body.partNumber}`,
						provider: "googleDrive",
					});
				}

				if (url === "/api/upload/multipart/complete") {
					expect(body.parts).toEqual([
						expect.objectContaining({
							partNumber: 1,
							etag: "drive-1",
							size: DRIVE_PART_BYTES,
						}),
						expect.objectContaining({
							partNumber: 2,
							etag: "drive-2",
							size: 4 * 1024 * 1024,
						}),
					]);
					return makeJsonResponse({ success: true });
				}

				throw new Error(`Unexpected fetch call: ${url}`);
			},
		);

		vi.stubGlobal("fetch", fetchMock);
		MockXMLHttpRequest.setOutcomes([
			{ type: "success", status: 308 },
			{ type: "success", status: 200 },
		]);

		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "drive-session",
			provider: "googleDrive",
			mimeType: "video/webm",
			subpath: "raw-upload.webm",
			setUploadStatus: vi.fn(),
			sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
		});

		uploader.handleChunk(
			makeBlob(10 * 1024 * 1024, "video/webm"),
			10 * 1024 * 1024,
		);
		uploader.handleChunk(makeBlob(10 * 1024 * 1024, "video/webm"), totalBytes);

		await uploader.finalize({
			finalBlob: makeBlob(totalBytes, "video/webm"),
			durationSeconds: 20,
			subpath: "raw-upload.webm",
		});

		expect(MockXMLHttpRequest.recordedHeaders[0]?.get("content-range")).toBe(
			`bytes 0-${DRIVE_PART_BYTES - 1}/*`,
		);
		expect(MockXMLHttpRequest.recordedHeaders[1]?.get("content-range")).toBe(
			`bytes ${DRIVE_PART_BYTES}-${totalBytes - 1}/${totalBytes}`,
		);
		expect(MockXMLHttpRequest.recordedHeaders[0]?.get("content-type")).toBe(
			"video/webm",
		);
	});

	it("finalizes Google Drive streamed chunks with a concrete total byte count", async () => {
		const totalBytes = DRIVE_PART_BYTES + 4 * 1024 * 1024;
		const fetchMock = vi.fn(
			async (input: RequestInfo | URL, init?: RequestInit) => {
				const url = input.toString();
				const body = init?.body ? JSON.parse(init.body as string) : null;

				if (url === "/api/upload/multipart/presign-part") {
					return makeJsonResponse({
						presignedUrl: `https://www.googleapis.com/upload/drive/v3/files/session-${body.partNumber}`,
						provider: "googleDrive",
					});
				}

				if (url === "/api/upload/multipart/complete") {
					expect(body.parts).toEqual([
						expect.objectContaining({
							partNumber: 1,
							etag: "drive-1",
							size: DRIVE_PART_BYTES,
						}),
						expect.objectContaining({
							partNumber: 2,
							etag: "drive-2",
							size: 4 * 1024 * 1024,
						}),
					]);
					return makeJsonResponse({ success: true });
				}

				throw new Error(`Unexpected fetch call: ${url}`);
			},
		);

		vi.stubGlobal("fetch", fetchMock);
		MockXMLHttpRequest.setOutcomes([
			{ type: "success", status: 308 },
			{ type: "success", status: 200 },
		]);

		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "drive-session",
			provider: "googleDrive",
			mimeType: "video/webm",
			subpath: "raw-upload.webm",
			setUploadStatus: vi.fn(),
			sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
		});

		uploader.handleChunk(
			makeBlob(10 * 1024 * 1024, "video/webm"),
			10 * 1024 * 1024,
		);
		uploader.handleChunk(makeBlob(10 * 1024 * 1024, "video/webm"), totalBytes);

		await uploader.finalize({
			durationSeconds: 20,
			subpath: "raw-upload.webm",
		});

		expect(MockXMLHttpRequest.recordedHeaders[0]?.get("content-range")).toBe(
			`bytes 0-${DRIVE_PART_BYTES - 1}/*`,
		);
		expect(MockXMLHttpRequest.recordedHeaders[1]?.get("content-range")).toBe(
			`bytes ${DRIVE_PART_BYTES}-${totalBytes - 1}/${totalBytes}`,
		);
	});

	it.each([
		[DRIVE_PART_BYTES - 1, false],
		[DRIVE_PART_BYTES, false],
		[DRIVE_PART_BYTES, true],
		[DRIVE_PART_BYTES + 1, false],
		[2 * DRIVE_PART_BYTES, false],
		[2 * DRIVE_PART_BYTES, true],
	] as const)(
		"declares the final Drive size for %i streamed bytes, final Blob: %s",
		async (totalBytes, withFinalBlob) => {
			const partCount = Math.ceil(totalBytes / DRIVE_PART_BYTES);
			const fetchMock = vi.fn(
				async (input: RequestInfo | URL, init?: RequestInit) => {
					if (input.toString().endsWith("/presign-part")) {
						return makeJsonResponse({
							presignedUrl:
								"https://www.googleapis.com/upload/drive/v3/files/session",
							provider: "googleDrive",
						});
					}
					expect(input.toString()).toBe("/api/upload/multipart/complete");
					const body = JSON.parse(String(init?.body));
					expect(body.parts).toEqual(
						Array.from({ length: partCount }, (_, index) => ({
							partNumber: index + 1,
							etag: `drive-${index + 1}`,
							size: Math.min(
								DRIVE_PART_BYTES,
								totalBytes - index * DRIVE_PART_BYTES,
							),
						})),
					);
					return makeJsonResponse({ success: true });
				},
			);
			vi.stubGlobal("fetch", fetchMock);
			MockXMLHttpRequest.setOutcomes(
				Array.from({ length: partCount }, (_, index) => ({
					type: "success",
					status: index === partCount - 1 ? 200 : 308,
				})),
			);
			const uploader = new InstantRecordingUploader({
				videoId,
				uploadId: "drive-session",
				provider: "googleDrive",
				mimeType: "video/webm",
				subpath: "raw-upload.webm",
				setUploadStatus: vi.fn(),
				sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
			});
			const blob = makeBlob(totalBytes, "video/webm");
			uploader.handleChunk(blob, totalBytes);
			await new Promise<void>((resolve) => setImmediate(resolve));

			const streamedPartCount = MockXMLHttpRequest.recordedParts.length;
			await uploader.finalize({
				finalBlob: withFinalBlob ? blob : undefined,
				durationSeconds: 20,
				subpath: "raw-upload.webm",
			});

			expect(
				MockXMLHttpRequest.recordedHeaders.map((headers) =>
					headers.get("content-range"),
				),
			).toEqual(
				Array.from({ length: partCount }, (_, index) => {
					const end = Math.min((index + 1) * DRIVE_PART_BYTES, totalBytes);
					return `bytes ${index * DRIVE_PART_BYTES}-${end - 1}/${end === totalBytes ? totalBytes : "*"}`;
				}),
			);
			expect(streamedPartCount).toBe(partCount - 1);
		},
	);

	it("completes multipart uploads with parts ordered by part number", async () => {
		const fetchMock = vi.fn(
			async (input: RequestInfo | URL, init?: RequestInit) => {
				const url = input.toString();
				const body = init?.body ? JSON.parse(init.body as string) : null;

				if (url === "/api/upload/multipart/presign-part") {
					return makeJsonResponse({
						presignedUrl: `https://uploads.example/part-${body.partNumber}`,
					});
				}

				if (url === "/api/upload/multipart/complete") {
					expect(body.parts).toEqual([
						expect.objectContaining({ partNumber: 1, etag: "etag-1" }),
						expect.objectContaining({ partNumber: 2, etag: "etag-2" }),
					]);
					return makeJsonResponse({ success: true });
				}

				throw new Error(`Unexpected fetch call: ${url}`);
			},
		);

		vi.stubGlobal("fetch", fetchMock);
		MockXMLHttpRequest.setOutcomes([
			{ type: "success", etag: "etag-1" },
			{ type: "success", etag: "etag-2" },
		]);

		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "upload-123",
			mimeType: "video/webm;codecs=vp9,opus",
			subpath: "raw-upload.webm",
			setUploadStatus: vi.fn(),
			sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
			onChunkStateChange: vi.fn(),
		});

		const firstChunk = makeBlob(
			STREAMED_PART_BYTES,
			"video/webm;codecs=vp9,opus",
		);
		const secondChunk = makeBlob(
			STREAMED_PART_BYTES,
			"video/webm;codecs=vp9,opus",
		);

		uploader.handleChunk(firstChunk, firstChunk.size);
		uploader.handleChunk(secondChunk, firstChunk.size + secondChunk.size);

		await uploader.finalize({
			durationSeconds: 14,
			subpath: "raw-upload.webm",
		});
	});

	it("refuses completion when a recorded chunk never reached the uploader", async () => {
		const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
			if (input.toString() === "/api/upload/multipart/presign-part") {
				return makeJsonResponse({
					presignedUrl: "https://uploads.example/part-1",
				});
			}
			throw new Error(`Unexpected fetch call: ${input}`);
		});
		vi.stubGlobal("fetch", fetchMock);
		MockXMLHttpRequest.setOutcomes([{ type: "success", etag: "etag-1" }]);
		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "upload-123",
			mimeType: "video/webm;codecs=vp9,opus",
			subpath: "raw-upload.webm",
			setUploadStatus: vi.fn(),
			sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
			onChunkStateChange: vi.fn(),
		});
		const chunk = makeBlob(STREAMED_PART_BYTES, "video/webm;codecs=vp9,opus");
		uploader.handleChunk(chunk, chunk.size + 100);
		await expect(
			uploader.finalize({ durationSeconds: 12, subpath: "raw-upload.webm" }),
		).rejects.toThrow("incomplete");
		expect(
			fetchMock.mock.calls.some(([input]) =>
				input.toString().endsWith("/complete"),
			),
		).toBe(false);
	});

	it("retries a failed part upload before completing", async () => {
		vi.useFakeTimers();

		const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
			const url = input.toString();

			if (url === "/api/upload/multipart/presign-part") {
				return makeJsonResponse({
					presignedUrl: `https://uploads.example/${fetchMock.mock.calls.length}`,
				});
			}

			if (url === "/api/upload/multipart/complete") {
				return makeJsonResponse({ success: true });
			}

			throw new Error(`Unexpected fetch call: ${url}`);
		});

		vi.stubGlobal("fetch", fetchMock);
		MockXMLHttpRequest.setOutcomes([
			{ type: "network-error" },
			{ type: "success", etag: "etag-retried" },
		]);

		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "upload-123",
			mimeType: "video/webm;codecs=vp9,opus",
			subpath: "raw-upload.webm",
			setUploadStatus: vi.fn(),
			sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
			onChunkStateChange: vi.fn(),
		});

		const chunk = makeBlob(STREAMED_PART_BYTES, "video/webm;codecs=vp9,opus");
		uploader.handleChunk(chunk, chunk.size);

		const finalizePromise = uploader.finalize({
			durationSeconds: 8,
			subpath: "raw-upload.webm",
		});

		await vi.runAllTimersAsync();
		await finalizePromise;

		const presignCalls = fetchMock.mock.calls.filter(
			([input]) => input.toString() === "/api/upload/multipart/presign-part",
		);
		expect(presignCalls).toHaveLength(2);
	});

	it("retries a stalled part upload before completing", async () => {
		vi.useFakeTimers();

		const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
			const url = input.toString();

			if (url === "/api/upload/multipart/presign-part") {
				return makeJsonResponse({
					presignedUrl: `https://uploads.example/${fetchMock.mock.calls.length}`,
				});
			}

			if (url === "/api/upload/multipart/complete") {
				return makeJsonResponse({ success: true });
			}

			throw new Error(`Unexpected fetch call: ${url}`);
		});

		vi.stubGlobal("fetch", fetchMock);
		MockXMLHttpRequest.setOutcomes([
			{ type: "pending" },
			{ type: "success", etag: "etag-after-stall" },
		]);

		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "upload-123",
			mimeType: "video/webm;codecs=vp9,opus",
			subpath: "raw-upload.webm",
			setUploadStatus: vi.fn(),
			sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
			onChunkStateChange: vi.fn(),
		});

		const chunk = makeBlob(STREAMED_PART_BYTES, "video/webm;codecs=vp9,opus");
		uploader.handleChunk(chunk, chunk.size);

		const finalizePromise = uploader.finalize({
			durationSeconds: 8,
			subpath: "raw-upload.webm",
		});

		await vi.advanceTimersByTimeAsync(30_500);
		await finalizePromise;

		const presignCalls = fetchMock.mock.calls.filter(
			([input]) => input.toString() === "/api/upload/multipart/presign-part",
		);
		expect(presignCalls).toHaveLength(2);
		expect(MockXMLHttpRequest.abortedCount).toBe(1);
	});

	it("marks the uploader as fatal after the final retry fails", async () => {
		vi.useFakeTimers();

		const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
			const url = input.toString();

			if (url === "/api/upload/multipart/presign-part") {
				return makeJsonResponse({
					presignedUrl: `https://uploads.example/${fetchMock.mock.calls.length}`,
				});
			}

			throw new Error(`Unexpected fetch call: ${url}`);
		});

		vi.stubGlobal("fetch", fetchMock);
		// One outcome per attempt; part uploads retry up to 8 times so a brief
		// network blip cannot kill a live recording.
		MockXMLHttpRequest.setOutcomes(
			Array.from({ length: 8 }, () => ({ type: "network-error" as const })),
		);

		const onFatalError = vi.fn();
		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "upload-123",
			mimeType: "video/webm;codecs=vp9,opus",
			subpath: "raw-upload.webm",
			setUploadStatus: vi.fn(),
			sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
			onChunkStateChange: vi.fn(),
			onFatalError,
		});

		const chunk = makeBlob(STREAMED_PART_BYTES, "video/webm;codecs=vp9,opus");
		uploader.handleChunk(chunk, chunk.size);

		const finalizePromise = uploader.finalize({
			durationSeconds: 8,
			subpath: "raw-upload.webm",
		});
		const finalizeExpectation = expect(finalizePromise).rejects.toThrow(
			"Failed to upload part 1: network error",
		);

		await vi.runAllTimersAsync();
		await finalizeExpectation;
		expect(onFatalError).toHaveBeenCalledTimes(1);
		expect(() => uploader.handleChunk(chunk, chunk.size)).toThrow(
			"Failed to upload part 1: network error",
		);
	});

	it("keeps finalize successful when server-side processing has not started yet", async () => {
		const fetchMock = vi.fn(
			async (input: RequestInfo | URL, init?: RequestInit) => {
				const url = input.toString();
				const body = init?.body ? JSON.parse(init.body as string) : null;

				if (url === "/api/upload/multipart/presign-part") {
					expect(body).toMatchObject({
						videoId,
						uploadId: "upload-123",
						partNumber: 1,
						subpath: "raw-upload.webm",
					});
					return makeJsonResponse({
						presignedUrl: "https://uploads.example/part-1",
					});
				}

				if (url === "/api/upload/multipart/complete") {
					return makeJsonResponse({
						success: true,
						processingStarted: false,
					});
				}

				throw new Error(`Unexpected fetch call: ${url}`);
			},
		);

		vi.stubGlobal("fetch", fetchMock);
		MockXMLHttpRequest.setOutcomes([{ type: "success", etag: "etag-1" }]);

		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "upload-123",
			mimeType: "video/webm;codecs=vp9,opus",
			subpath: "raw-upload.webm",
			setUploadStatus: vi.fn(),
			sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
		});

		const chunk = makeBlob(STREAMED_PART_BYTES, "video/webm;codecs=vp9,opus");
		uploader.handleChunk(chunk, chunk.size);

		await expect(
			uploader.finalize({
				durationSeconds: 12,
				subpath: "raw-upload.webm",
			}),
		).resolves.toBeUndefined();
		expect(uploader.getProcessingStarted()).toBe(false);
	});

	it("treats interrupted multipart completion as uncertain instead of fatal cleanup", async () => {
		vi.useFakeTimers();

		const fetchMock = vi.fn(
			async (input: RequestInfo | URL, init?: RequestInit) => {
				const url = input.toString();
				const body = init?.body ? JSON.parse(init.body as string) : null;

				if (url === "/api/upload/multipart/presign-part") {
					expect(body).toMatchObject({
						videoId,
						uploadId: "upload-123",
						partNumber: 1,
						subpath: "raw-upload.webm",
					});
					return makeJsonResponse({
						presignedUrl: "https://uploads.example/part-1",
					});
				}

				if (url === "/api/upload/multipart/complete") {
					return new Response("gateway timeout", { status: 504 });
				}

				throw new Error(`Unexpected fetch call: ${url}`);
			},
		);

		vi.stubGlobal("fetch", fetchMock);
		MockXMLHttpRequest.setOutcomes([{ type: "success", etag: "etag-1" }]);

		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "upload-123",
			mimeType: "video/webm;codecs=vp9,opus",
			subpath: "raw-upload.webm",
			setUploadStatus: vi.fn(),
			sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
		});

		const chunk = makeBlob(STREAMED_PART_BYTES, "video/webm;codecs=vp9,opus");
		uploader.handleChunk(chunk, chunk.size);

		const finalizePromise = uploader.finalize({
			durationSeconds: 12,
			subpath: "raw-upload.webm",
		});
		const finalizeExpectation = expect(finalizePromise).rejects.toBeInstanceOf(
			MultipartCompletionUncertainError,
		);

		await vi.runAllTimersAsync();
		await finalizeExpectation;

		// The completion call is the one request whose loss can strand a
		// finished upload, so transient failures are retried before giving up.
		const completeCalls = fetchMock.mock.calls.filter(
			([input]) => input.toString() === "/api/upload/multipart/complete",
		);
		expect(completeCalls).toHaveLength(4);
	});

	it("keeps a later missing-session response uncertain after an earlier lost completion", async () => {
		vi.useFakeTimers();
		let retrying = false;
		const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
			if (input.toString().endsWith("/presign-part"))
				return makeJsonResponse({
					presignedUrl: "https://uploads.example/part",
				});
			return new Response(retrying ? "NoSuchUpload" : "gateway timeout", {
				status: retrying ? 404 : 504,
			});
		});
		vi.stubGlobal("fetch", fetchMock);
		MockXMLHttpRequest.setOutcomes([{ type: "success", etag: "etag-1" }]);
		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "same-upload",
			mimeType: "video/webm",
			subpath: "raw-upload.webm",
			setUploadStatus: vi.fn(),
			sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
		});
		const options = {
			finalBlob: makeBlob(10, "video/webm"),
			durationSeconds: 1,
			subpath: "raw-upload.webm",
		};
		const first = expect(uploader.finalize(options)).rejects.toBeInstanceOf(
			MultipartCompletionUncertainError,
		);
		await vi.runAllTimersAsync();
		await first;
		retrying = true;
		await expect(uploader.finalize(options)).rejects.toBeInstanceOf(
			MultipartCompletionUncertainError,
		);
		expect(
			fetchMock.mock.calls.filter(([input]) =>
				input.toString().endsWith("/presign-part"),
			),
		).toHaveLength(1);
	});

	it("requires an explicit successful completion receipt", async () => {
		vi.useFakeTimers();
		vi.stubGlobal(
			"fetch",
			vi.fn(async (input: RequestInfo | URL) =>
				makeJsonResponse(
					input.toString().endsWith("/presign-part")
						? { presignedUrl: "https://uploads.example/part" }
						: { success: false },
				),
			),
		);
		MockXMLHttpRequest.setOutcomes([{ type: "success", etag: "etag-1" }]);
		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "upload",
			mimeType: "video/webm",
			subpath: "raw-upload.webm",
			setUploadStatus: vi.fn(),
			sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
		});
		const rejected = expect(
			uploader.finalize({
				finalBlob: makeBlob(10, "video/webm"),
				durationSeconds: 1,
				subpath: "raw-upload.webm",
			}),
		).rejects.toBeInstanceOf(MultipartCompletionUncertainError);
		await vi.runAllTimersAsync();
		await rejected;
	});

	it.each(["reject", "hang"])(
		"does not turn confirmed upload success into failure when progress updates %s",
		async (mode) => {
			vi.stubGlobal(
				"fetch",
				vi.fn(async (input: RequestInfo | URL) =>
					makeJsonResponse(
						input.toString().endsWith("/presign-part")
							? { presignedUrl: "https://uploads.example/part" }
							: { success: true },
					),
				),
			);
			MockXMLHttpRequest.setOutcomes([{ type: "success", etag: "etag-1" }]);
			const sendProgressUpdate = vi.fn(() =>
				mode === "reject"
					? Promise.reject(new Error("Progress unavailable"))
					: new Promise<void>(() => {}),
			);
			const uploader = new InstantRecordingUploader({
				videoId,
				uploadId: "upload",
				mimeType: "video/webm",
				subpath: "raw-upload.webm",
				setUploadStatus: vi.fn(),
				sendProgressUpdate,
			});
			await expect(
				uploader.finalize({
					finalBlob: makeBlob(10, "video/webm"),
					durationSeconds: 1,
					subpath: "raw-upload.webm",
				}),
			).resolves.toBeUndefined();
		},
	);

	it("suspends local work without aborting a remote upload and cannot report it completed", async () => {
		const fetchMock = vi.fn();
		vi.stubGlobal("fetch", fetchMock);
		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "upload",
			mimeType: "video/webm",
			subpath: "raw-upload.webm",
			setUploadStatus: vi.fn(),
			sendProgressUpdate: vi.fn(),
		});
		uploader.suspend();
		await expect(
			uploader.finalize({
				finalBlob: makeBlob(10, "video/webm"),
				durationSeconds: 1,
				subpath: "raw-upload.webm",
			}),
		).rejects.toThrow("cancelled");
		expect(fetchMock).not.toHaveBeenCalled();
	});

	it("surfaces upload overflow before multipart completion", async () => {
		const onOverflow = vi.fn();

		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "upload-123",
			mimeType: "video/webm;codecs=vp9,opus",
			subpath: "raw-upload.webm",
			setUploadStatus: vi.fn(),
			sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
			onOverflow,
		});

		const chunk = makeBlob(OVERFLOW_PART_BYTES, "video/webm;codecs=vp9,opus");

		expect(() => uploader.handleChunk(chunk, chunk.size)).toThrow(
			"Upload could not keep up with recording",
		);
		expect(onOverflow).toHaveBeenCalledTimes(1);
		await expect(
			uploader.finalize({
				durationSeconds: 20,
				subpath: "raw-upload.webm",
			}),
		).rejects.toThrow("Upload could not keep up with recording");
	});

	it("uploads large finalized blobs in multiple parts without hitting live overflow limits", async () => {
		const fetchMock = vi.fn(
			async (input: RequestInfo | URL, init?: RequestInit) => {
				const url = input.toString();
				const body = init?.body ? JSON.parse(init.body as string) : null;

				if (url === "/api/upload/multipart/presign-part") {
					return makeJsonResponse({
						presignedUrl: `https://uploads.example/part-${body.partNumber}`,
					});
				}

				if (url === "/api/upload/multipart/complete") {
					expect(body.parts).toHaveLength(9);
					expect(body.parts[0]).toMatchObject({
						partNumber: 1,
						etag: "etag-1",
					});
					expect(body.parts[8]).toMatchObject({
						partNumber: 9,
						etag: "etag-9",
					});
					return makeJsonResponse({ success: true });
				}

				throw new Error(`Unexpected fetch call: ${url}`);
			},
		);

		vi.stubGlobal("fetch", fetchMock);
		MockXMLHttpRequest.setOutcomes(
			Array.from({ length: 9 }, (_, index) => ({
				type: "success" as const,
				etag: `etag-${index + 1}`,
			})),
		);

		const sendProgressUpdate = vi.fn().mockResolvedValue(undefined);
		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "upload-123",
			mimeType: "video/mp4",
			subpath: "raw-upload.mp4",
			setUploadStatus: vi.fn(),
			sendProgressUpdate,
			onChunkStateChange: vi.fn(),
		});

		await uploader.finalize({
			finalBlob: makeBlob(FINALIZED_BLOB_BYTES, "video/mp4"),
			durationSeconds: 180,
			subpath: "raw-upload.mp4",
		});

		const presignCalls = fetchMock.mock.calls.filter(
			([input]) => input.toString() === "/api/upload/multipart/presign-part",
		);
		expect(presignCalls).toHaveLength(9);
		expect(sendProgressUpdate).toHaveBeenLastCalledWith(
			FINALIZED_BLOB_BYTES,
			FINALIZED_BLOB_BYTES,
		);
	});

	it("aborts multipart uploads with the raw subpath on cancel", async () => {
		const fetchMock = vi.fn(
			async (input: RequestInfo | URL, init?: RequestInit) => {
				const url = input.toString();
				const body = init?.body ? JSON.parse(init.body as string) : null;

				if (url === "/api/upload/multipart/abort") {
					expect(body).toEqual({
						videoId,
						uploadId: "upload-123",
						subpath: "raw-upload.webm",
					});
					return makeJsonResponse({ success: true });
				}

				throw new Error(`Unexpected fetch call: ${url}`);
			},
		);

		vi.stubGlobal("fetch", fetchMock);

		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "upload-123",
			mimeType: "video/webm;codecs=vp9,opus",
			subpath: "raw-upload.webm",
			setUploadStatus: vi.fn(),
			sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
		});

		await uploader.cancel();

		expect(fetchMock).toHaveBeenCalledTimes(1);
	});

	it.each(["s3", "googleDrive"] as const)(
		"restarts %s without a network request until a part has been queued",
		async (provider) => {
			const requests = vi.spyOn(globalThis, "fetch");
			onTestFinished(() => requests.mockRestore());
			const uploader = new InstantRecordingUploader({
				videoId,
				provider,
				uploadId: "empty-session",
				mimeType: "video/webm",
				subpath: "raw-upload.webm",
				setUploadStatus: vi.fn(),
				sendProgressUpdate: async () => {},
			});
			uploader.handleChunk(new Blob(["discard"]), 7);
			expect(await uploader.restartSession()).toEqual({
				uploadId: "empty-session",
				provider,
			});
			await expect(
				uploader.finalize({ durationSeconds: 1, subpath: "raw-upload.webm" }),
			).rejects.toThrow(/cancelled/);
			expect(requests).not.toHaveBeenCalled();
		},
	);

	it.each([
		["s3", 200],
		["googleDrive", 200],
		["s3", 504],
	] as const)(
		"waits for the old %s upload to abort (HTTP %i) before reopening the same video",
		async (provider, abortStatus) => {
			const requests: { path: string | undefined; body: unknown }[] = [];
			const server = createServer();
			onTestFinished(() => {
				server.close();
				server.closeAllConnections();
			});
			const abortRequest = new Promise<ServerResponse>((resolve) => {
				server.on("request", async (req, res) => {
					requests.push({ path: req.url, body: await json(req) });
					res.setHeader("Content-Type", "application/json");
					if (req.url === "/api/upload/multipart/presign-part") {
						res.end(
							JSON.stringify({
								presignedUrl: "https://uploads.example/part",
								provider,
							}),
						);
					} else if (req.url === "/api/upload/multipart/abort") {
						resolve(res);
					} else if (req.url === "/api/upload/multipart/initiate") {
						res.end(JSON.stringify({ uploadId: "new", provider }));
					} else {
						res.writeHead(404).end();
					}
				});
			});
			server.listen(0, "127.0.0.1");
			await once(server, "listening");
			const address = server.address();
			if (!address || typeof address === "string") throw new Error("No port");
			const partSent = new Promise<void>((resolve) => {
				MockXMLHttpRequest.setOutcomes([{ type: "pending", onSend: resolve }]);
			});
			const uploader = new InstantRecordingUploader({
				videoId,
				provider,
				uploadId: "old",
				mimeType: "video/webm",
				subpath: "raw-upload.webm",
				api: { baseUrl: `http://127.0.0.1:${address.port}` },
				setUploadStatus: vi.fn(),
				sendProgressUpdate: async () => {},
			});
			const chunk = makeBlob(
				provider === "s3" ? STREAMED_PART_BYTES : DRIVE_PART_BYTES + 1,
				"video/webm",
			);
			uploader.handleChunk(chunk, chunk.size);
			await partSent;
			const next = uploader.restartSession();
			expect(MockXMLHttpRequest.abortedCount).toBe(1);
			const response = await abortRequest;
			const target = { videoId, subpath: "raw-upload.webm" };
			expect(requests).toMatchObject([
				{ path: "/api/upload/multipart/presign-part", body: target },
				{
					path: "/api/upload/multipart/abort",
					body: { ...target, uploadId: "old" },
				},
			]);
			response
				.writeHead(abortStatus)
				.end(JSON.stringify({ success: abortStatus === 200 }));
			if (abortStatus !== 200) {
				await expect(next).rejects.toThrow(/504/);
				expect(requests).toHaveLength(2);
				return;
			}
			expect(await next).toEqual({ uploadId: "new", provider });
			expect(requests[2]).toMatchObject({
				path: "/api/upload/multipart/initiate",
				body: target,
			});
		},
	);

	it("aborts in-flight part uploads immediately on cancel", async () => {
		const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
			const url = input.toString();

			if (url === "/api/upload/multipart/presign-part") {
				return makeJsonResponse({
					presignedUrl: "https://uploads.example/part-1",
				});
			}

			if (url === "/api/upload/multipart/abort") {
				return makeJsonResponse({ success: true });
			}

			throw new Error(`Unexpected fetch call: ${url}`);
		});

		vi.stubGlobal("fetch", fetchMock);
		MockXMLHttpRequest.setOutcomes([{ type: "pending" }]);

		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "upload-123",
			mimeType: "video/webm;codecs=vp9,opus",
			subpath: "raw-upload.webm",
			setUploadStatus: vi.fn(),
			sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
		});

		const chunk = makeBlob(STREAMED_PART_BYTES, "video/webm;codecs=vp9,opus");
		uploader.handleChunk(chunk, chunk.size);

		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(fetchMock).toHaveBeenCalledWith(
			"/api/upload/multipart/presign-part",
			expect.objectContaining({
				method: "POST",
			}),
		);
		expect(MockXMLHttpRequest.outcomes).toHaveLength(0);
		await uploader.cancel();

		expect(MockXMLHttpRequest.abortedCount).toBe(1);
		expect(fetchMock).toHaveBeenCalledWith(
			"/api/upload/multipart/abort",
			expect.objectContaining({
				method: "POST",
			}),
		);
	});

	it("cancels cleanly while waiting to retry a failed part upload", async () => {
		const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
			const url = input.toString();

			if (url === "/api/upload/multipart/presign-part") {
				return makeJsonResponse({
					presignedUrl: "https://uploads.example/part-1",
				});
			}

			if (url === "/api/upload/multipart/abort") {
				return makeJsonResponse({ success: true });
			}

			throw new Error(`Unexpected fetch call: ${url}`);
		});

		vi.stubGlobal("fetch", fetchMock);
		MockXMLHttpRequest.setOutcomes([{ type: "network-error" }]);

		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "upload-123",
			mimeType: "video/webm;codecs=vp9,opus",
			subpath: "raw-upload.webm",
			setUploadStatus: vi.fn(),
			sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
		});

		const chunk = makeBlob(STREAMED_PART_BYTES, "video/webm;codecs=vp9,opus");
		uploader.handleChunk(chunk, chunk.size);

		await new Promise((resolve) => setTimeout(resolve, 0));

		await expect(
			Promise.race([
				uploader.cancel().then(() => "cancelled"),
				new Promise((resolve) => setTimeout(() => resolve("timeout"), 50)),
			]),
		).resolves.toBe("cancelled");
	});
	it.each(["cancel", "suspend"] as const)(
		"%s stops pending presigns and queued parts without waiting for the API timeout",
		async (action) => {
			vi.useFakeTimers();
			const presignSignals: AbortSignal[] = [];
			const releasePresigns: Array<() => void> = [];
			const fetchMock = vi.fn(
				(input: RequestInfo | URL, init?: RequestInit) => {
					if (input.toString().endsWith("/abort")) {
						expect(init?.signal?.aborted).toBe(false);
						return Promise.resolve(makeJsonResponse({ success: true }));
					}
					expect(input.toString()).toMatch(/\/presign-part$/);
					const signal = init?.signal as AbortSignal;
					presignSignals.push(signal);
					return new Promise<Response>((resolve, reject) => {
						releasePresigns.push(() =>
							resolve(
								makeJsonResponse({
									presignedUrl: "https://uploads.example/part",
								}),
							),
						);
						signal.addEventListener("abort", () => reject(signal.reason), {
							once: true,
						});
					});
				},
			);
			vi.stubGlobal("fetch", fetchMock);
			MockXMLHttpRequest.setOutcomes([]);
			const onFatalError = vi.fn();
			const uploader = new InstantRecordingUploader({
				videoId,
				uploadId: "upload-123",
				mimeType: "video/webm",
				subpath: "raw-upload.webm",
				setUploadStatus: vi.fn(),
				sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
				onFatalError,
			});
			uploader.handleChunk(
				makeBlob(4 * STREAMED_PART_BYTES, "video/webm"),
				4 * STREAMED_PART_BYTES,
			);
			await vi.advanceTimersByTimeAsync(0);
			expect(presignSignals).toHaveLength(3);
			let settled = false;
			const cancellation =
				action === "cancel"
					? uploader.cancel()
					: Promise.resolve(uploader.suspend());
			void cancellation.then(() => {
				settled = true;
			});
			try {
				await vi.advanceTimersByTimeAsync(0);
				expect(presignSignals.every((signal) => signal.aborted)).toBe(true);
				expect(settled).toBe(true);
				expect(MockXMLHttpRequest.recordedParts).toHaveLength(0);
				expect(onFatalError).not.toHaveBeenCalled();
				expect(
					fetchMock.mock.calls.filter(([input]) =>
						input.toString().endsWith("/abort"),
					),
				).toHaveLength(action === "cancel" ? 1 : 0);
			} finally {
				for (const release of releasePresigns) release();
				await cancellation;
			}
		},
	);

	it.each([
		["cancel", false],
		["suspend", false],
		["cancel", true],
		["suspend", true],
	] as const)(
		"%s interrupts pending completion (late response: %s) while retaining its uncertain outcome",
		async (action, lateResponse) => {
			vi.useFakeTimers();
			let completeSignal: AbortSignal | undefined;
			let releaseCompletion: (() => void) | undefined;
			const fetchMock = vi.fn(
				(input: RequestInfo | URL, init?: RequestInit) => {
					if (input.toString().endsWith("/presign-part")) {
						return Promise.resolve(
							makeJsonResponse({
								presignedUrl: "https://uploads.example/part-1",
							}),
						);
					}
					if (input.toString().endsWith("/abort")) {
						expect(init?.signal?.aborted).toBe(false);
						return Promise.resolve(makeJsonResponse({ success: true }));
					}
					completeSignal = init?.signal as AbortSignal;
					return new Promise<Response>((resolve, reject) => {
						releaseCompletion = () =>
							resolve(makeJsonResponse({ success: true }));
						if (!lateResponse)
							completeSignal?.addEventListener(
								"abort",
								() => reject(completeSignal?.reason),
								{ once: true },
							);
					});
				},
			);
			vi.stubGlobal("fetch", fetchMock);
			MockXMLHttpRequest.setOutcomes([{ type: "success", etag: "etag-1" }]);
			const setUploadStatus = vi.fn();
			const uploader = new InstantRecordingUploader({
				videoId,
				uploadId: "upload-123",
				mimeType: "video/webm",
				subpath: "raw-upload.webm",
				setUploadStatus,
				sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
			});
			let outcome: unknown;
			const finalization = uploader
				.finalize({
					finalBlob: makeBlob(10, "video/webm"),
					durationSeconds: 1,
					subpath: "raw-upload.webm",
				})
				.catch((error: unknown) => {
					outcome = error;
				});
			await vi.advanceTimersByTimeAsync(0);
			expect(completeSignal).toBeDefined();
			setUploadStatus.mockClear();
			try {
				await uploader[action]();
				if (lateResponse) releaseCompletion?.();
				await vi.advanceTimersByTimeAsync(0);
				expect(completeSignal?.aborted).toBe(true);
				expect(outcome).toBeInstanceOf(MultipartCompletionUncertainError);
				expect(setUploadStatus).not.toHaveBeenCalled();
			} finally {
				releaseCompletion?.();
				await finalization;
			}
		},
	);

	it("suspending during completion backoff cancels the wait and sends no further completion", async () => {
		vi.useFakeTimers();
		const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
			if (input.toString().endsWith("/presign-part")) {
				return makeJsonResponse({
					presignedUrl: "https://uploads.example/part-1",
				});
			}
			return new Response("Unavailable", { status: 503 });
		});
		vi.stubGlobal("fetch", fetchMock);
		MockXMLHttpRequest.setOutcomes([{ type: "success", etag: "etag-1" }]);
		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "upload-123",
			mimeType: "video/webm",
			subpath: "raw-upload.webm",
			setUploadStatus: vi.fn(),
			sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
		});
		let outcome: unknown;
		const finalization = uploader
			.finalize({
				finalBlob: makeBlob(10, "video/webm"),
				durationSeconds: 1,
				subpath: "raw-upload.webm",
			})
			.catch((error: unknown) => {
				outcome = error;
			});
		await vi.advanceTimersByTimeAsync(0);
		expect(
			fetchMock.mock.calls.filter(([input]) =>
				input.toString().endsWith("/complete"),
			),
		).toHaveLength(1);
		uploader.suspend();
		await vi.advanceTimersByTimeAsync(0);
		const immediateOutcome = outcome;
		await vi.advanceTimersByTimeAsync(8_000);
		await finalization;
		expect(immediateOutcome).toBeInstanceOf(MultipartCompletionUncertainError);
		expect(
			fetchMock.mock.calls.filter(([input]) =>
				input.toString().endsWith("/complete"),
			),
		).toHaveLength(1);
	});

	it("stops retrying a part when its recording no longer exists", async () => {
		const fetchMock = vi.fn(
			async () =>
				new Response(
					JSON.stringify({ error: "Video not found", code: "VIDEO_NOT_FOUND" }),
					{
						status: 404,
					},
				),
		);
		vi.stubGlobal("fetch", fetchMock);
		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "upload-123",
			mimeType: "video/webm",
			subpath: "raw-upload.webm",
			setUploadStatus: vi.fn(),
			sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
		});
		const chunk = makeBlob(STREAMED_PART_BYTES, "video/webm");
		uploader.handleChunk(chunk, chunk.size);
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(fetchMock).toHaveBeenCalledTimes(1);
		await expect(
			uploader.finalize({
				durationSeconds: 1,
				width: 320,
				height: 180,
				subpath: "raw-upload.webm",
			}),
		).rejects.toThrow("404");
	});
	it("retains retries for an unrelated presign 404", async () => {
		const fetchMock = vi.fn(
			async () => new Response("Not found", { status: 404 }),
		);
		vi.stubGlobal("fetch", fetchMock);
		const uploader = new InstantRecordingUploader({
			videoId,
			uploadId: "upload-123",
			mimeType: "video/webm",
			subpath: "raw-upload.webm",
			setUploadStatus: vi.fn(),
			sendProgressUpdate: vi.fn().mockResolvedValue(undefined),
		});
		const chunk = makeBlob(STREAMED_PART_BYTES, "video/webm");
		uploader.handleChunk(chunk, chunk.size);
		await new Promise((resolve) => setTimeout(resolve, 600));
		expect(fetchMock.mock.calls.length).toBeGreaterThan(1);
		await uploader.cancel();
	});
});
