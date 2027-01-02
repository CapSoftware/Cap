import {
	afterAll,
	afterEach,
	beforeAll,
	describe,
	expect,
	setSystemTime,
	test,
} from "bun:test";
import { createHash, createHmac } from "node:crypto";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
	DEFAULT_UPLOAD_CONCURRENCY,
	DEFAULT_UPLOAD_PART_SIZE,
	S3,
	type S3Config,
	uploadPartSize,
} from "./s3";

const MIN_S3_PART_BYTES = 5 << 20;

function sha256(bytes: Uint8Array): string {
	return createHash("sha256").update(bytes).digest("hex");
}

function makePatternBytes(length: number, seed: number): Uint8Array {
	const out = new Uint8Array(length);
	const words = new Uint32Array(
		out.buffer,
		out.byteOffset,
		Math.floor(length / 4),
	);
	let state = seed >>> 0 || 1;
	for (let i = 0; i < words.length; i++) {
		state ^= state << 13;
		state ^= state >>> 17;
		state ^= state << 5;
		words[i] = state >>> 0;
	}
	for (let i = words.length * 4; i < length; i++) {
		state ^= state << 13;
		state ^= state >>> 17;
		state ^= state << 5;
		out[i] = state & 0xff;
	}
	return out;
}

function verifySigV4(
	request: Request,
	config: Pick<S3Config, "accessKeyId" | "secretAccessKey" | "region">,
) {
	const auth = request.headers.get("authorization");
	if (!auth) throw new Error("missing authorization header");
	const match = auth.match(
		/^AWS4-HMAC-SHA256 Credential=([^/]+)\/(\d{8})\/([^/]+)\/s3\/aws4_request, SignedHeaders=([^,]+), Signature=([0-9a-f]{64})$/,
	);
	if (!match) throw new Error(`malformed authorization header: ${auth}`);
	const [, accessKeyId, date, region, signedHeadersRaw, signature] = match;
	if (accessKeyId !== config.accessKeyId || region !== config.region) {
		throw new Error("credential scope mismatch");
	}
	const url = new URL(request.url);
	const amzDate = request.headers.get("x-amz-date");
	const payloadHash = request.headers.get("x-amz-content-sha256");
	if (!amzDate || !payloadHash) throw new Error("missing x-amz headers");
	const signedHeaders = signedHeadersRaw?.split(";") ?? [];
	const canonicalHeaders = signedHeaders
		.map((name) => {
			const value = name === "host" ? url.host : request.headers.get(name);
			if (value === null) throw new Error(`missing signed header ${name}`);
			return `${name}:${value.trim()}\n`;
		})
		.join("");
	const queryPairs = [...url.searchParams.entries()]
		.map(([k, v]) => [encodeURIComponent(k), encodeURIComponent(v)] as const)
		.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
		.map(([k, v]) => `${k}=${v}`)
		.join("&");
	const canonical = [
		request.method,
		url.pathname,
		queryPairs,
		canonicalHeaders,
		signedHeadersRaw,
		payloadHash,
	].join("\n");
	const scope = `${date}/${region}/s3/aws4_request`;
	const toSign = [
		"AWS4-HMAC-SHA256",
		amzDate,
		scope,
		createHash("sha256").update(canonical).digest("hex"),
	].join("\n");
	const hmac = (key: Buffer | string, value: string) =>
		createHmac("sha256", key).update(value).digest();
	const kDate = hmac(`AWS4${config.secretAccessKey}`, date ?? "");
	const kRegion = hmac(kDate, region ?? "");
	const kService = hmac(kRegion, "s3");
	const kSigning = hmac(kService, "aws4_request");
	const expected = hmac(kSigning, toSign).toString("hex");
	if (signature !== expected) {
		throw new Error(`signature mismatch: got ${signature}, want ${expected}`);
	}
}

type ActiveUpload = {
	key: string;
	contentType: string | null;
	acl: string | null;
	parts: Map<number, { bytes: Uint8Array; etag: string }>;
};

type LocalS3Hooks = {
	verifyAuth?: boolean;
	onUploadPart?: (context: {
		key: string;
		uploadId: string;
		partNumber: number;
		attempt: number;
		inflight: number;
		body: Uint8Array;
	}) => Promise<Response | undefined> | Response | undefined;
	completeIfNoneMatchStatus?: 409 | 412;
	omitExistingOnHead?: boolean;
};

function createLocalS3Server(hooks: LocalS3Hooks = {}) {
	const bucket = "render-farm";
	const accessKeyId = "TESTAKID";
	const secretAccessKey = "test-secret-access-key-0123456789";
	const region = "us-east-1";

	let nextUploadSeq = 1;
	let currentInflight = 0;
	let peakInflight = 0;
	let createCalls = 0;
	let completeCalls = 0;
	let headCalls = 0;
	const aborts: { uploadId: string; inflightAtAbort: number }[] = [];
	const partAttempts = new Map<number, number>();
	const startedParts: number[] = [];
	const completedPartOrders: number[][] = [];
	const completedPartSizes: number[][] = [];
	const lastCompleteHeaders: Record<string, string | null> = {};
	const uploads = new Map<string, ActiveUpload>();
	const objects = new Map<
		string,
		{ bytes: Uint8Array; contentType: string | null; acl: string | null }
	>();
	let authError: Error | null = null;

	const server = Bun.serve({
		port: 0,
		hostname: "127.0.0.1",
		maxRequestBodySize: 256 << 20,
		async fetch(request) {
			if (hooks.verifyAuth) {
				try {
					verifySigV4(request, { accessKeyId, secretAccessKey, region });
				} catch (error) {
					authError ??=
						error instanceof Error ? error : new Error(String(error));
					return new Response(authError.message, { status: 403 });
				}
			}

			const url = new URL(request.url);
			if (url.pathname === "/ping") {
				return new Response("ok", { status: 200 });
			}
			const prefix = `/${bucket}/`;
			if (!url.pathname.startsWith(prefix)) {
				return new Response("invalid bucket", { status: 404 });
			}
			const key = decodeURIComponent(url.pathname.slice(prefix.length));
			const uploadId = url.searchParams.get("uploadId");
			const partNumberParam = url.searchParams.get("partNumber");

			if (request.method === "POST" && url.searchParams.has("uploads")) {
				createCalls++;
				const id = `upload-${nextUploadSeq++}`;
				uploads.set(id, {
					key,
					contentType: request.headers.get("content-type"),
					acl: request.headers.get("x-amz-acl"),
					parts: new Map(),
				});
				return new Response(
					`<InitiateMultipartUploadResult><UploadId>${id}</UploadId></InitiateMultipartUploadResult>`,
					{ status: 200, headers: { "content-type": "application/xml" } },
				);
			}

			if (request.method === "PUT" && uploadId && partNumberParam) {
				const upload = uploads.get(uploadId);
				if (!upload || upload.key !== key) {
					return new Response("<Error><Code>NoSuchUpload</Code></Error>", {
						status: 404,
					});
				}
				const partNumber = Number(partNumberParam);
				const attempt = (partAttempts.get(partNumber) ?? 0) + 1;
				partAttempts.set(partNumber, attempt);
				startedParts.push(partNumber);
				currentInflight++;
				if (currentInflight > peakInflight) peakInflight = currentInflight;
				try {
					const body = new Uint8Array(await request.arrayBuffer());
					const override = await hooks.onUploadPart?.({
						key,
						uploadId,
						partNumber,
						attempt,
						inflight: currentInflight,
						body,
					});
					if (override) return override;
					const etag = `"${sha256(body)}"`;
					upload.parts.set(partNumber, { bytes: body, etag });
					return new Response(null, { status: 200, headers: { etag } });
				} finally {
					currentInflight--;
				}
			}

			if (request.method === "POST" && uploadId) {
				completeCalls++;
				lastCompleteHeaders["if-none-match"] =
					request.headers.get("if-none-match");
				const upload = uploads.get(uploadId);
				if (!upload || upload.key !== key) {
					return new Response("<Error><Code>NoSuchUpload</Code></Error>", {
						status: 404,
					});
				}
				const xml = await request.text();
				const requestedParts: { partNumber: number; etag: string }[] = [];
				for (const match of xml.matchAll(
					/<Part><PartNumber>(\d+)<\/PartNumber><ETag>([^<]+)<\/ETag><\/Part>/g,
				)) {
					requestedParts.push({
						partNumber: Number(match[1]),
						etag: match[2] ?? "",
					});
				}
				if (requestedParts.length === 0) {
					return new Response("<Error><Code>MalformedXML</Code></Error>", {
						status: 400,
					});
				}
				const partNumbers: number[] = [];
				const partSizes: number[] = [];
				let totalBytes = 0;
				const storedParts: Uint8Array[] = [];
				for (let i = 0; i < requestedParts.length; i++) {
					const part = requestedParts[i];
					if (!part) continue;
					if (
						i > 0 &&
						part.partNumber <= (requestedParts[i - 1]?.partNumber ?? 0)
					) {
						return new Response(
							"<Error><Code>InvalidPartOrder</Code></Error>",
							{ status: 400 },
						);
					}
					const uploaded = upload.parts.get(part.partNumber);
					if (!uploaded || uploaded.etag !== part.etag) {
						return new Response("<Error><Code>InvalidPart</Code></Error>", {
							status: 400,
						});
					}
					if (
						i < requestedParts.length - 1 &&
						uploaded.bytes.byteLength < MIN_S3_PART_BYTES
					) {
						return new Response("<Error><Code>EntityTooSmall</Code></Error>", {
							status: 400,
						});
					}
					partNumbers.push(part.partNumber);
					partSizes.push(uploaded.bytes.byteLength);
					storedParts.push(uploaded.bytes);
					totalBytes += uploaded.bytes.byteLength;
				}
				if (
					request.headers.get("if-none-match") === "*" &&
					(objects.has(key) || hooks.completeIfNoneMatchStatus)
				) {
					return new Response(
						"<Error><Code>PreconditionFailed</Code></Error>",
						{ status: hooks.completeIfNoneMatchStatus ?? 412 },
					);
				}
				const assembled = new Uint8Array(totalBytes);
				let offset = 0;
				for (const chunk of storedParts) {
					assembled.set(chunk, offset);
					offset += chunk.byteLength;
				}
				completedPartOrders.push(partNumbers);
				completedPartSizes.push(partSizes);
				objects.set(key, {
					bytes: assembled,
					contentType: upload.contentType,
					acl: upload.acl,
				});
				uploads.delete(uploadId);
				return new Response(
					`<CompleteMultipartUploadResult><Key>${key}</Key></CompleteMultipartUploadResult>`,
					{ status: 200, headers: { "content-type": "application/xml" } },
				);
			}

			if (request.method === "DELETE" && uploadId) {
				aborts.push({ uploadId, inflightAtAbort: currentInflight });
				uploads.delete(uploadId);
				return new Response(null, { status: 204 });
			}

			if (request.method === "HEAD") {
				headCalls++;
				const object = hooks.omitExistingOnHead ? undefined : objects.get(key);
				if (!object) return new Response(null, { status: 404 });
				return new Response(null, {
					status: 200,
					headers: { "content-length": String(object.bytes.byteLength) },
				});
			}

			return new Response("not found", { status: 404 });
		},
	});

	const config: S3Config = {
		endpoint: `http://127.0.0.1:${server.port}`,
		region,
		bucket,
		accessKeyId,
		secretAccessKey,
		virtualHost: false,
	};

	return {
		server,
		config,
		objects,
		uploads,
		aborts,
		partAttempts,
		startedParts,
		completedPartOrders,
		completedPartSizes,
		lastCompleteHeaders,
		stats: () => ({
			currentInflight,
			peakInflight,
			createCalls,
			completeCalls,
			headCalls,
			authError,
		}),
		stop: () => server.stop(true),
	};
}

describe("uploadPartSize", () => {
	test("defaults to 16 MiB and scales up to stay within S3's 10,000-part limit", () => {
		expect(DEFAULT_UPLOAD_PART_SIZE).toBe(16 << 20);
		expect(DEFAULT_UPLOAD_CONCURRENCY).toBe(8);
		expect(uploadPartSize(0)).toBe(16 << 20);
		expect(uploadPartSize(100 << 20)).toBe(16 << 20);
		expect(uploadPartSize(10_000 * (16 << 20))).toBe(16 << 20);

		for (const size of [160 * 1024 ** 3, 256 * 1024 ** 3, 5 * 1024 ** 4]) {
			const partSize = uploadPartSize(size);
			expect(partSize).toBeGreaterThanOrEqual(DEFAULT_UPLOAD_PART_SIZE);
			expect(Math.ceil(size / partSize)).toBeLessThanOrEqual(10_000);
		}
	});

	test("clamps small custom part sizes to S3's 5 MiB minimum and ignores invalid values", () => {
		expect(uploadPartSize(50 << 20, 5 << 20)).toBe(5 << 20);
		expect(uploadPartSize(50 << 20, 1024)).toBe(MIN_S3_PART_BYTES);
		expect(uploadPartSize(50 << 20, 0)).toBe(DEFAULT_UPLOAD_PART_SIZE);
		expect(uploadPartSize(50 << 20, -10)).toBe(DEFAULT_UPLOAD_PART_SIZE);
		expect(uploadPartSize(50 << 20, Number.NaN)).toBe(DEFAULT_UPLOAD_PART_SIZE);
		expect(uploadPartSize(50 << 20, Number.POSITIVE_INFINITY)).toBe(
			DEFAULT_UPLOAD_PART_SIZE,
		);
	});
});

describe("S3.uploadFile parallel multipart", () => {
	let tempDir = "";
	let emptyPath = "";
	let smallPath = "";
	let smallHash = "";
	let exact16Path = "";
	let exact16Hash = "";
	let exact10Path = "";
	let exact10Hash = "";
	let large42Path = "";
	let large42Hash = "";
	let large42Size = 0;

	beforeAll(() => {
		tempDir = mkdtempSync(join(tmpdir(), "rf-s3-multipart-"));

		emptyPath = join(tempDir, "empty.mp4");
		writeFileSync(emptyPath, new Uint8Array(0));

		const small = makePatternBytes(12_345, 0x1111);
		smallPath = join(tempDir, "small.mp4");
		writeFileSync(smallPath, small);
		smallHash = sha256(small);

		const exact16 = makePatternBytes(16 << 20, 0x2222);
		exact16Path = join(tempDir, "exact-16m.mp4");
		writeFileSync(exact16Path, exact16);
		exact16Hash = sha256(exact16);

		const exact10 = makePatternBytes(10 << 20, 0x3333);
		exact10Path = join(tempDir, "exact-10m.mp4");
		writeFileSync(exact10Path, exact10);
		exact10Hash = sha256(exact10);

		const large42 = makePatternBytes((42 << 20) + 777, 0x4444);
		large42Path = join(tempDir, "large-42m.mp4");
		writeFileSync(large42Path, large42);
		large42Hash = sha256(large42);
		large42Size = large42.byteLength;
	});

	afterAll(() => {
		if (tempDir) rmSync(tempDir, { recursive: true, force: true });
	});

	test("reassembles 0 B, small, exact boundary, and 42+ MiB files bit-exactly with valid SigV4", async () => {
		const local = createLocalS3Server({ verifyAuth: true });
		try {
			const s3 = new S3({
				...local.config,
				acl: "bucket-owner-full-control",
			});

			expect(await s3.uploadFile("out/empty.mp4", emptyPath, "video/mp4")).toBe(
				0,
			);
			const emptyObj = local.objects.get("out/empty.mp4");
			expect(emptyObj?.bytes.byteLength).toBe(0);
			expect(emptyObj?.contentType).toBe("video/mp4");
			expect(emptyObj?.acl).toBe("bucket-owner-full-control");
			expect(local.completedPartOrders[0]).toEqual([1]);
			expect(local.completedPartSizes[0]).toEqual([0]);

			expect(await s3.uploadFile("out/small.mp4", smallPath, "video/mp4")).toBe(
				12_345,
			);
			const smallObj = local.objects.get("out/small.mp4");
			expect(smallObj && sha256(smallObj.bytes)).toBe(smallHash);
			expect(local.completedPartOrders[1]).toEqual([1]);
			expect(local.completedPartSizes[1]).toEqual([12_345]);

			expect(
				await s3.uploadFile("out/exact-16m.mp4", exact16Path, "video/mp4"),
			).toBe(16 << 20);
			const exact16Obj = local.objects.get("out/exact-16m.mp4");
			expect(exact16Obj && sha256(exact16Obj.bytes)).toBe(exact16Hash);
			expect(local.completedPartOrders[2]).toEqual([1]);
			expect(local.completedPartSizes[2]).toEqual([16 << 20]);

			expect(
				await s3.uploadFile("out/exact-10m.mp4", exact10Path, "video/mp4", {
					partSize: MIN_S3_PART_BYTES,
					concurrency: 2,
				}),
			).toBe(10 << 20);
			const exact10Obj = local.objects.get("out/exact-10m.mp4");
			expect(exact10Obj && sha256(exact10Obj.bytes)).toBe(exact10Hash);
			expect(local.completedPartOrders[3]).toEqual([1, 2]);
			expect(local.completedPartSizes[3]).toEqual([
				MIN_S3_PART_BYTES,
				MIN_S3_PART_BYTES,
			]);

			expect(
				await s3.uploadFile("out/large-42m.mp4", large42Path, "video/mp4"),
			).toBe(large42Size);
			const largeObj = local.objects.get("out/large-42m.mp4");
			expect(largeObj?.bytes.byteLength).toBe(large42Size);
			expect(largeObj && sha256(largeObj.bytes)).toBe(large42Hash);
			expect(local.completedPartOrders[4]).toEqual([1, 2, 3]);
			expect(local.completedPartSizes[4]).toEqual([
				16 << 20,
				16 << 20,
				(10 << 20) + 777,
			]);
			expect(local.stats().authError).toBeNull();
			expect(local.aborts).toHaveLength(0);
		} finally {
			local.stop();
		}
	});

	test("hits configured concurrency cap, never exceeds it, and preserves order on out-of-order part completion", async () => {
		const targetConcurrency = 3;
		const gates = new Map<
			number,
			ReturnType<typeof Promise.withResolvers<void>>
		>();
		const batchFull = Promise.withResolvers<void>();
		let initialArrivals = 0;

		const local = createLocalS3Server({
			onUploadPart: async ({ partNumber }) => {
				if (partNumber <= targetConcurrency) {
					const gate = Promise.withResolvers<void>();
					gates.set(partNumber, gate);
					initialArrivals++;
					if (initialArrivals === targetConcurrency) {
						batchFull.resolve();
					}
					await gate.promise;
				}
				return undefined;
			},
		});

		try {
			const s3 = new S3(local.config);
			const uploadPromise = s3.uploadFile(
				"out/ordered.mp4",
				large42Path,
				"video/mp4",
				{
					partSize: MIN_S3_PART_BYTES,
					concurrency: targetConcurrency,
				},
			);

			await batchFull.promise;
			expect(local.stats().currentInflight).toBe(targetConcurrency);
			expect(local.stats().peakInflight).toBe(targetConcurrency);

			for (let p = targetConcurrency; p >= 1; p--) {
				gates.get(p)?.resolve();
			}

			expect(await uploadPromise).toBe(large42Size);
			expect(local.stats().peakInflight).toBe(targetConcurrency);
			expect(local.completedPartOrders[0]).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9]);
			const sizes = local.completedPartSizes[0] ?? [];
			expect(sizes).toHaveLength(9);
			for (const size of sizes.slice(0, -1)) {
				expect(size).toBeGreaterThanOrEqual(MIN_S3_PART_BYTES);
			}
			const stored = local.objects.get("out/ordered.mp4");
			expect(stored && sha256(stored.bytes)).toBe(large42Hash);
		} finally {
			local.stop();
		}
	});

	test("respects RF_UPLOAD_CONCURRENCY, option override, and invalid env fallback to default", async () => {
		const savedEnv = process.env.RF_UPLOAD_CONCURRENCY;
		const runWithBarrier = async (
			expectedPeak: number,
			options: { concurrency?: number },
		) => {
			const gates: ReturnType<typeof Promise.withResolvers<void>>[] = [];
			const reached = Promise.withResolvers<void>();
			const local = createLocalS3Server({
				onUploadPart: async () => {
					if (gates.length < expectedPeak) {
						const gate = Promise.withResolvers<void>();
						gates.push(gate);
						if (gates.length === expectedPeak) reached.resolve();
						await gate.promise;
					}
					return undefined;
				},
			});
			try {
				const s3 = new S3(local.config);
				const pending = s3.uploadFile("out/env.mp4", large42Path, "video/mp4", {
					partSize: MIN_S3_PART_BYTES,
					...options,
				});
				await reached.promise;
				expect(local.stats().peakInflight).toBe(expectedPeak);
				for (const gate of gates) gate.resolve();
				expect(await pending).toBe(large42Size);
				expect(local.stats().peakInflight).toBe(expectedPeak);
				const stored = local.objects.get("out/env.mp4");
				expect(stored && sha256(stored.bytes)).toBe(large42Hash);
			} finally {
				local.stop();
			}
		};

		try {
			process.env.RF_UPLOAD_CONCURRENCY = "4";
			await runWithBarrier(4, {});
			await runWithBarrier(2, { concurrency: 2 });

			process.env.RF_UPLOAD_CONCURRENCY = "invalid";
			await runWithBarrier(DEFAULT_UPLOAD_CONCURRENCY, {});
		} finally {
			if (savedEnv === undefined) delete process.env.RF_UPLOAD_CONCURRENCY;
			else process.env.RF_UPLOAD_CONCURRENCY = savedEnv;
		}
	});

	test("mid-upload failure stops new parts, cancels sibling retry backoff, waits for in-flight parts, and aborts multipart", async () => {
		const allThreeArrived = Promise.withResolvers<void>();
		const part1InBackoff = Promise.withResolvers<void>();
		const backoffAborted = Promise.withResolvers<void>();
		const part3Release = Promise.withResolvers<void>();
		let arrived = 0;

		const local = createLocalS3Server({
			onUploadPart: async ({ partNumber }) => {
				arrived++;
				if (arrived === 3) allThreeArrived.resolve();
				await allThreeArrived.promise;
				if (partNumber === 1) {
					return new Response("transient server error", { status: 500 });
				}
				if (partNumber === 2) {
					await part1InBackoff.promise;
					return new Response("invalid part 2 payload", { status: 400 });
				}
				if (partNumber === 3) {
					await part3Release.promise;
					return undefined;
				}
				return undefined;
			},
		});

		try {
			const s3 = new S3(local.config);
			const uploadPromise = s3.uploadFile(
				"out/fail.mp4",
				large42Path,
				"video/mp4",
				{
					partSize: MIN_S3_PART_BYTES,
					concurrency: 3,
					// A real backoff can elapse before the abort on a busy runner.
					retryWait: (_ms, signal) =>
						new Promise((resolve) => {
							signal?.addEventListener(
								"abort",
								() => {
									backoffAborted.resolve();
									resolve(false);
								},
								{ once: true },
							);
							part1InBackoff.resolve();
						}),
				},
			);

			await backoffAborted.promise;
			expect(local.aborts).toHaveLength(0);
			expect(local.stats().currentInflight).toBe(1);

			part3Release.resolve();

			await expect(uploadPromise).rejects.toThrow(
				"S3 PUT out/fail.mp4 -> 400: invalid part 2 payload",
			);
			expect(local.aborts).toHaveLength(1);
			expect(local.aborts[0]?.inflightAtAbort).toBe(0);
			expect(local.stats().completeCalls).toBe(0);
			expect(local.partAttempts.get(1)).toBe(1);
			expect([...new Set(local.startedParts)].sort((a, b) => a - b)).toEqual([
				1, 2, 3,
			]);
			expect(local.uploads.size).toBe(0);
			expect(local.objects.has("out/fail.mp4")).toBe(false);
		} finally {
			local.stop();
		}
	});

	test("uploadPart keeps authoritative ETag when response body stream ends early", async () => {
		const { createServer } = await import("node:net");
		let requests = 0;
		// A raw socket, so the headers and one chunk are certain to be sent
		// before the connection ends without the terminating chunk.
		const server = createServer((socket) => {
			let received = "";
			socket.on("error", () => {});
			socket.on("data", (data) => {
				received += data.toString("latin1");
				const headerEnd = received.indexOf("\r\n\r\n");
				if (headerEnd < 0 || received.length < headerEnd + 4 + 4) return;
				received = "";
				requests++;
				socket.write(
					'HTTP/1.1 200 OK\r\nETag: "authoritative-etag"\r\nTransfer-Encoding: chunked\r\n\r\nc\r\npartial-body\r\n',
					() => socket.end(),
				);
			});
		});
		await new Promise<void>((resolve) =>
			server.listen(0, "127.0.0.1", resolve),
		);
		const address = server.address();
		if (!address || typeof address === "string") {
			server.close();
			throw new Error("expected tcp address");
		}
		try {
			const s3 = new S3({
				endpoint: `http://127.0.0.1:${address.port}`,
				region: "us-east-1",
				bucket: "test-bucket",
				accessKeyId: "AKIDEXAMPLE",
				secretAccessKey: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
				virtualHost: false,
			});
			const etag = await s3.uploadPart(
				"out/truncated-ack.mp4",
				"upload-1",
				1,
				new Uint8Array([1, 2, 3, 4]),
			);
			expect(etag).toBe('"authoritative-etag"');
			expect(requests).toBe(1);
		} finally {
			server.close();
		}
	});

	test("fails fast on a missing file without initiating a multipart upload", async () => {
		const local = createLocalS3Server();
		try {
			const s3 = new S3(local.config);
			await expect(
				s3.uploadFile(
					"out/missing.mp4",
					join(tempDir, "does-not-exist.mp4"),
					"video/mp4",
				),
			).rejects.toThrow();
			expect(local.stats().createCalls).toBe(0);
			expect(local.aborts).toHaveLength(0);
		} finally {
			local.stop();
		}
	});

	test.each([412, 409] as const)(
		"ifNoneMatch returning %i aborts multipart, reads HEAD, and returns existing size without overwriting",
		async (status) => {
			const existingBytes = makePatternBytes(98_765, 0x5555);
			const existingHash = sha256(existingBytes);
			const local = createLocalS3Server({
				completeIfNoneMatchStatus: status,
			});
			local.objects.set("out/existing.mp4", {
				bytes: existingBytes,
				contentType: "video/mp4",
				acl: null,
			});
			try {
				const s3 = new S3(local.config);
				const returnedSize = await s3.uploadFile(
					"out/existing.mp4",
					exact10Path,
					"video/mp4",
					{
						ifNoneMatch: true,
						partSize: MIN_S3_PART_BYTES,
						concurrency: 2,
					},
				);
				expect(returnedSize).toBe(existingBytes.byteLength);
				expect(local.lastCompleteHeaders["if-none-match"]).toBe("*");
				expect(local.aborts).toHaveLength(1);
				expect(local.stats().headCalls).toBe(1);
				expect(local.uploads.size).toBe(0);
				const preserved = local.objects.get("out/existing.mp4");
				expect(preserved && sha256(preserved.bytes)).toBe(existingHash);
			} finally {
				local.stop();
			}
		},
	);

	test("ifNoneMatch returning 409 when HEAD returns 404 aborts once and throws", async () => {
		const local = createLocalS3Server({
			completeIfNoneMatchStatus: 409,
			omitExistingOnHead: true,
		});
		try {
			const s3 = new S3(local.config);
			await expect(
				s3.uploadFile("out/race.mp4", smallPath, "video/mp4", {
					ifNoneMatch: true,
				}),
			).rejects.toThrow("out/race.mp4 was being written concurrently");
			expect(local.aborts).toHaveLength(1);
			expect(local.stats().headCalls).toBe(1);
		} finally {
			local.stop();
		}
	});
});

describe("S3 signingKey cache invalidation", () => {
	afterEach(() => {
		setSystemTime();
	});

	const baseConfig = (): S3Config => ({
		endpoint: "https://s3.us-east-1.amazonaws.com",
		region: "us-east-1",
		bucket: "media",
		accessKeyId: "AKIDONE",
		secretAccessKey: "secret-key-one",
		virtualHost: true,
	});

	test("matches fresh S3 instances across same-day reuse, UTC rollover, credential rotation, and region changes", () => {
		setSystemTime(new Date("2026-10-26T09:00:00.000Z"));
		const s3 = new S3(baseConfig());

		const day1Sign = s3.sign("PUT", "exports/video.mp4", {
			partNumber: "1",
			uploadId: "u1",
		});
		const day1Presign = s3.presign("GET", "exports/video.mp4", 3600);
		expect(day1Sign.headers.authorization).toBe(
			new S3(baseConfig()).sign("PUT", "exports/video.mp4", {
				partNumber: "1",
				uploadId: "u1",
			}).headers.authorization,
		);
		expect(day1Presign).toBe(
			new S3(baseConfig()).presign("GET", "exports/video.mp4", 3600),
		);

		setSystemTime(new Date("2026-10-26T23:59:59.000Z"));
		expect(s3.sign("GET", "exports/video.mp4").headers.authorization).toBe(
			new S3(baseConfig()).sign("GET", "exports/video.mp4").headers
				.authorization,
		);

		setSystemTime(new Date("2026-10-27T00:00:00.000Z"));
		const day2Sign = s3.sign("PUT", "exports/video.mp4", {
			partNumber: "1",
			uploadId: "u1",
		});
		const day2Presign = s3.presign("GET", "exports/video.mp4", 3600);
		expect(day2Sign.headers.authorization).not.toBe(
			day1Sign.headers.authorization,
		);
		expect(day2Sign.headers.authorization).toBe(
			new S3(baseConfig()).sign("PUT", "exports/video.mp4", {
				partNumber: "1",
				uploadId: "u1",
			}).headers.authorization,
		);
		expect(day2Presign).toBe(
			new S3(baseConfig()).presign("GET", "exports/video.mp4", 3600),
		);

		s3.config.accessKeyId = "AKIDTWO";
		s3.config.secretAccessKey = "secret-key-two";
		s3.config.sessionToken = "rotated-session-token";
		const rotatedExpected = new S3({ ...s3.config });
		const rotatedSign = s3.sign("PUT", "exports/video.mp4", {
			partNumber: "2",
			uploadId: "u1",
		});
		expect(rotatedSign.headers.authorization).not.toBe(
			day2Sign.headers.authorization,
		);
		expect(rotatedSign.headers.authorization).toBe(
			rotatedExpected.sign("PUT", "exports/video.mp4", {
				partNumber: "2",
				uploadId: "u1",
			}).headers.authorization,
		);
		expect(s3.presign("GET", "exports/video.mp4", 3600)).toBe(
			rotatedExpected.presign("GET", "exports/video.mp4", 3600),
		);

		s3.config.region = "eu-west-1";
		const regionExpected = new S3({ ...s3.config });
		expect(s3.sign("GET", "exports/video.mp4").headers.authorization).toBe(
			regionExpected.sign("GET", "exports/video.mp4").headers.authorization,
		);
		expect(s3.presign("GET", "exports/video.mp4", 3600)).toBe(
			regionExpected.presign("GET", "exports/video.mp4", 3600),
		);
	});
});
