import { createHash, createHmac } from "node:crypto";

// Minimal SigV4 S3 client. Bun's built-in client can't upload a multipart
// part under a caller-chosen part number, which is the whole trick here:
// every chunk worker PUTs its bytes straight into the final object's
// multipart upload, so assembly never moves video data again.

export type S3Config = {
	endpoint: string;
	region: string;
	bucket: string;
	accessKeyId: string;
	secretAccessKey: string;
	sessionToken?: string;
	virtualHost: boolean;
	/** Use the EC2 instance role (IMDSv2) instead of static keys. */
	imds?: boolean;
	/**
	 * Canned ACL for new objects. Writing into another account's bucket needs
	 * `bucket-owner-full-control`, or its owner cannot read what we wrote
	 * unless the bucket enforces bucket ownership.
	 */
	acl?: string;
};

export function s3ConfigFromEnv(env = process.env): S3Config {
	const required = (name: string) => {
		const value = env[name];
		if (!value) throw new Error(`${name} is not set`);
		return value;
	};
	const imds = env.RF_S3_IMDS === "1";
	return {
		endpoint: required("RF_S3_ENDPOINT"),
		region: env.RF_S3_REGION || "auto",
		bucket: required("RF_S3_BUCKET"),
		accessKeyId: imds ? "" : required("RF_S3_ACCESS_KEY_ID"),
		secretAccessKey: imds ? "" : required("RF_S3_SECRET_ACCESS_KEY"),
		virtualHost: env.RF_S3_URL_STYLE !== "path",
		imds,
	};
}

/**
 * The bucket holding recordings and receiving exports. Defaults to the render
 * farm's own bucket; `RF_MEDIA_S3_*` points it at the product's bucket, which
 * may belong to another account (same credentials, granted by its policy).
 */
export function mediaS3ConfigFromEnv(env = process.env): S3Config {
	const base = s3ConfigFromEnv(env);
	if (!env.RF_MEDIA_S3_BUCKET) return base;
	return {
		...base,
		endpoint: env.RF_MEDIA_S3_ENDPOINT || base.endpoint,
		region: env.RF_MEDIA_S3_REGION || base.region,
		bucket: env.RF_MEDIA_S3_BUCKET,
		acl: "bucket-owner-full-control",
	};
}

const EMPTY_SHA = createHash("sha256").update("").digest("hex");

function encodeUriComponent(value: string) {
	return encodeURIComponent(value).replace(
		/[!'()*]/g,
		(character) => `%${character.charCodeAt(0).toString(16).toUpperCase()}`,
	);
}

function encodeKey(key: string) {
	return key.split("/").map(encodeUriComponent).join("/");
}

function hmac(key: Buffer | string, value: string) {
	return createHmac("sha256", key).update(value).digest();
}

export const DEFAULT_UPLOAD_PART_SIZE = 16 << 20;
export const DEFAULT_UPLOAD_CONCURRENCY = 8;
const MIN_UPLOAD_PART_SIZE = 5 << 20;
const MAX_UPLOAD_PARTS = 10_000;

export type UploadFileOptions = {
	ifNoneMatch?: boolean;
	concurrency?: number;
	partSize?: number;
	onRetryBackoff?: (delayMs: number, signal?: AbortSignal) => void;
};

export function uploadPartSize(
	fileSize: number,
	requestedPartSize?: number,
): number {
	const base =
		requestedPartSize !== undefined &&
		Number.isFinite(requestedPartSize) &&
		requestedPartSize > 0
			? Math.max(MIN_UPLOAD_PART_SIZE, Math.floor(requestedPartSize))
			: DEFAULT_UPLOAD_PART_SIZE;
	if (fileSize <= base * MAX_UPLOAD_PARTS) return base;
	return Math.ceil(fileSize / MAX_UPLOAD_PARTS);
}

function resolveUploadConcurrency(value: number | undefined): number {
	const raw =
		value ??
		(process.env.RF_UPLOAD_CONCURRENCY !== undefined
			? Number(process.env.RF_UPLOAD_CONCURRENCY)
			: DEFAULT_UPLOAD_CONCURRENCY);
	if (!Number.isFinite(raw) || raw < 1) return DEFAULT_UPLOAD_CONCURRENCY;
	return Math.floor(raw);
}

function sleepAbortable(
	ms: number,
	signal?: AbortSignal,
	onWait?: (delayMs: number, signal?: AbortSignal) => void,
): Promise<boolean> {
	if (signal?.aborted) return Promise.resolve(false);
	if (!signal) {
		onWait?.(ms, undefined);
		return Bun.sleep(ms).then(() => true);
	}
	return new Promise((resolve) => {
		const onAbort = () => {
			clearTimeout(timer);
			resolve(false);
		};
		const timer = setTimeout(() => {
			signal.removeEventListener("abort", onAbort);
			resolve(true);
		}, ms);
		signal.addEventListener("abort", onAbort, { once: true });
		onWait?.(ms, signal);
	});
}

async function drainResponseBody(response: Response): Promise<void> {
	if (!response.body) return;
	const reader = response.body.getReader();
	try {
		while (!(await reader.read()).done) {}
	} catch {
		await reader.cancel().catch(() => {});
	} finally {
		reader.releaseLock();
	}
}

export class S3 {
	private expiresAt = 0;
	private fetchedAt = 0;
	private refreshing: Promise<void> | null = null;
	private cachedSigningKey: {
		date: string;
		secretAccessKey: string;
		region: string;
		key: Buffer;
	} | null = null;

	constructor(readonly config: S3Config) {}

	/** Refresh instance-role credentials from IMDSv2 when close to expiry. */
	/**
	 * Presigns with credentials refreshed first. A URL signed with instance-role
	 * credentials stops working when they expire, so its lifetime is capped at
	 * theirs (up to ~6 h after issue); longer-lived playback needs a CDN.
	 */
	async presignFresh(method: string, key: string, expiresSeconds: number) {
		await this.ready(Math.min(expiresSeconds * 1000, 60 * 60_000));
		const remaining = this.config.imds
			? Math.floor((this.expiresAt - Date.now()) / 1000) - 60
			: expiresSeconds;
		return this.presign(
			method,
			key,
			Math.max(60, Math.min(expiresSeconds, remaining)),
		);
	}

	async ready(minRemainingMs = 5 * 60_000) {
		if (!this.config.imds || Date.now() < this.expiresAt - minRemainingMs)
			return;
		// Instance credentials rotate on AWS's schedule; asking again sooner
		// returns the same ones, so only the hard 5 min floor forces a fetch.
		if (
			Date.now() - this.fetchedAt < 60_000 &&
			Date.now() < this.expiresAt - 5 * 60_000
		) {
			return;
		}
		this.refreshing ??= (async () => {
			const signal = AbortSignal.timeout(5_000);
			const metadata = async (url: string, init?: RequestInit) => {
				const response = await fetch(url, { ...init, signal });
				if (!response.ok) {
					throw new Error(`IMDS request failed: ${response.status}`);
				}
				return response;
			};
			const token = (
				await (
					await metadata("http://169.254.169.254/latest/api/token", {
						method: "PUT",
						headers: { "x-aws-ec2-metadata-token-ttl-seconds": "21600" },
					})
				).text()
			).trim();
			if (!token) throw new Error("IMDS returned an empty token");
			const headers = { "x-aws-ec2-metadata-token": token };
			const base =
				"http://169.254.169.254/latest/meta-data/iam/security-credentials/";
			const role = (await (await metadata(base, { headers })).text())
				.trim()
				.split("\n")[0];
			if (!role) throw new Error("IMDS returned an empty role");
			const credentials: unknown = await (
				await metadata(`${base}${role}`, { headers })
			).json();
			if (
				!credentials ||
				typeof credentials !== "object" ||
				!("Code" in credentials) ||
				credentials.Code !== "Success" ||
				!("AccessKeyId" in credentials) ||
				typeof credentials.AccessKeyId !== "string" ||
				!credentials.AccessKeyId ||
				!("SecretAccessKey" in credentials) ||
				typeof credentials.SecretAccessKey !== "string" ||
				!credentials.SecretAccessKey ||
				!("Token" in credentials) ||
				typeof credentials.Token !== "string" ||
				!credentials.Token ||
				!("Expiration" in credentials) ||
				typeof credentials.Expiration !== "string"
			) {
				throw new Error("IMDS returned invalid credentials");
			}
			const expiresAt = Date.parse(credentials.Expiration);
			if (!Number.isFinite(expiresAt) || expiresAt <= Date.now()) {
				throw new Error("IMDS returned expired or invalid credentials");
			}
			this.config.accessKeyId = credentials.AccessKeyId;
			this.config.secretAccessKey = credentials.SecretAccessKey;
			this.config.sessionToken = credentials.Token;
			this.cachedSigningKey = null;
			this.expiresAt = expiresAt;
			this.fetchedAt = Date.now();
		})().finally(() => {
			this.refreshing = null;
		});
		await this.refreshing;
	}

	private target(key: string) {
		const endpoint = new URL(this.config.endpoint);
		if (this.config.virtualHost) {
			return {
				host: `${this.config.bucket}.${endpoint.host}`,
				path: `/${encodeKey(key)}`,
				origin: `${endpoint.protocol}//${this.config.bucket}.${endpoint.host}`,
			};
		}
		return {
			host: endpoint.host,
			path: `/${this.config.bucket}/${encodeKey(key)}`,
			origin: `${endpoint.protocol}//${endpoint.host}`,
		};
	}

	private signingKey(date: string) {
		const cached = this.cachedSigningKey;
		if (
			cached &&
			cached.date === date &&
			cached.secretAccessKey === this.config.secretAccessKey &&
			cached.region === this.config.region
		) {
			return cached.key;
		}
		const kDate = hmac(`AWS4${this.config.secretAccessKey}`, date);
		const kRegion = hmac(kDate, this.config.region);
		const kService = hmac(kRegion, "s3");
		const key = hmac(kService, "aws4_request");
		this.cachedSigningKey = {
			date,
			secretAccessKey: this.config.secretAccessKey,
			region: this.config.region,
			key,
		};
		return key;
	}

	private canonicalQuery(query: Record<string, string>) {
		return Object.entries(query)
			.map(
				([name, value]) =>
					[encodeUriComponent(name), encodeUriComponent(value)] as const,
			)
			.sort(([left], [right]) => (left < right ? -1 : left > right ? 1 : 0))
			.map(([name, value]) => `${name}=${value}`)
			.join("&");
	}

	sign(
		method: string,
		key: string,
		query: Record<string, string> = {},
		headers: Record<string, string> = {},
		payloadHash = "UNSIGNED-PAYLOAD",
	) {
		const { host, path, origin } = this.target(key);
		const now = new Date();
		const amzDate = now.toISOString().replace(/[:-]|\.\d{3}/g, "");
		const date = amzDate.slice(0, 8);
		const all: Record<string, string> = {
			...Object.fromEntries(
				Object.entries(headers).map(([name, value]) => [
					name.toLowerCase(),
					value,
				]),
			),
			host,
			"x-amz-date": amzDate,
			"x-amz-content-sha256": payloadHash,
			...(this.config.sessionToken
				? { "x-amz-security-token": this.config.sessionToken }
				: {}),
		};
		const names = Object.keys(all).sort();
		const canonicalHeaders = names
			.map((name) => `${name}:${String(all[name]).trim()}\n`)
			.join("");
		const signedHeaders = names.join(";");
		const canonicalQuery = this.canonicalQuery(query);
		const canonical = [
			method,
			path,
			canonicalQuery,
			canonicalHeaders,
			signedHeaders,
			payloadHash,
		].join("\n");
		const scope = `${date}/${this.config.region}/s3/aws4_request`;
		const toSign = [
			"AWS4-HMAC-SHA256",
			amzDate,
			scope,
			createHash("sha256").update(canonical).digest("hex"),
		].join("\n");
		const signature = createHmac("sha256", this.signingKey(date))
			.update(toSign)
			.digest("hex");
		const { host: _host, ...sendHeaders } = all;
		return {
			url: `${origin}${path}${canonicalQuery ? `?${canonicalQuery}` : ""}`,
			headers: {
				...sendHeaders,
				authorization: `AWS4-HMAC-SHA256 Credential=${this.config.accessKeyId}/${scope}, SignedHeaders=${signedHeaders}, Signature=${signature}`,
			},
		};
	}

	presign(
		method: string,
		key: string,
		expiresSeconds = 3600,
		query: Record<string, string> = {},
	) {
		const { host, path, origin } = this.target(key);
		const amzDate = new Date().toISOString().replace(/[:-]|\.\d{3}/g, "");
		const date = amzDate.slice(0, 8);
		const scope = `${date}/${this.config.region}/s3/aws4_request`;
		const all = {
			...query,
			"X-Amz-Algorithm": "AWS4-HMAC-SHA256",
			"X-Amz-Credential": `${this.config.accessKeyId}/${scope}`,
			"X-Amz-Date": amzDate,
			"X-Amz-Expires": String(expiresSeconds),
			"X-Amz-SignedHeaders": "host",
			...(this.config.sessionToken
				? { "X-Amz-Security-Token": this.config.sessionToken }
				: {}),
		};
		const canonicalQuery = this.canonicalQuery(all);
		const canonical = [
			method,
			path,
			canonicalQuery,
			`host:${host}\n`,
			"host",
			"UNSIGNED-PAYLOAD",
		].join("\n");
		const toSign = [
			"AWS4-HMAC-SHA256",
			amzDate,
			scope,
			createHash("sha256").update(canonical).digest("hex"),
		].join("\n");
		const signature = createHmac("sha256", this.signingKey(date))
			.update(toSign)
			.digest("hex");
		return `${origin}${path}?${canonicalQuery}&X-Amz-Signature=${signature}`;
	}

	private async send(
		method: string,
		key: string,
		options: {
			query?: Record<string, string>;
			headers?: Record<string, string>;
			body?: Uint8Array | string;
			expect?: number[];
			retrySignal?: AbortSignal;
			onRetryBackoff?: (delayMs: number, signal?: AbortSignal) => void;
		} = {},
	) {
		const payloadHash =
			options.body === undefined
				? EMPTY_SHA
				: typeof options.body === "string"
					? createHash("sha256").update(options.body).digest("hex")
					: "UNSIGNED-PAYLOAD";
		await this.ready();
		for (let attempt = 0; ; attempt++) {
			const signed = this.sign(
				method,
				key,
				options.query,
				options.headers,
				payloadHash,
			);
			let response: Response;
			try {
				response = await fetch(signed.url, {
					method,
					headers: signed.headers,
					body: options.body as BodyInit | undefined,
				});
			} catch (error) {
				// Object stores drop connections under bursty fan-out; back off
				// with jitter rather than failing the chunk.
				if (
					attempt < 8 &&
					(await sleepAbortable(
						Math.min(8000, 250 * 2 ** attempt) * (0.5 + Math.random()),
						options.retrySignal,
						options.onRetryBackoff,
					))
				) {
					continue;
				}
				throw error;
			}
			const expect = options.expect ?? [200, 204, 206];
			if (expect.includes(response.status)) return response;
			const text = await response.text();
			if (
				(response.status >= 500 ||
					response.status === 429 ||
					response.status === 408) &&
				attempt < 8 &&
				(await sleepAbortable(
					Math.min(8000, 250 * 2 ** attempt) * (0.5 + Math.random()),
					options.retrySignal,
					options.onRetryBackoff,
				))
			) {
				continue;
			}
			throw new Error(
				`S3 ${method} ${key} -> ${response.status}: ${text.slice(0, 300)}`,
			);
		}
	}

	async head(key: string) {
		const response = await this.send("HEAD", key, { expect: [200, 404] });
		if (response.status === 404) return null;
		return { size: Number(response.headers.get("content-length") ?? 0) };
	}

	async getRange(key: string, start: number, endInclusive: number) {
		const response = await this.send("GET", key, {
			headers: { range: `bytes=${start}-${endInclusive}` },
		});
		return new Uint8Array(await response.arrayBuffer());
	}

	/** `getRange` plus the ETag, which S3 reports for the whole object. */
	async getRangeTagged(key: string, start: number, endInclusive: number) {
		const response = await this.send("GET", key, {
			headers: { range: `bytes=${start}-${endInclusive}` },
		});
		return {
			bytes: new Uint8Array(await response.arrayBuffer()),
			etag: response.headers.get("etag"),
		};
	}

	async getStream(key: string, start?: number, endInclusive?: number) {
		const response = await this.send("GET", key, {
			headers:
				start === undefined
					? {}
					: { range: `bytes=${start}-${endInclusive ?? ""}` },
		});
		if (!response.body) throw new Error(`S3 GET ${key} returned no body`);
		return response.body;
	}

	async get(key: string) {
		const response = await this.send("GET", key);
		return new Uint8Array(await response.arrayBuffer());
	}

	private writeHeaders(contentType?: string): Record<string, string> {
		return {
			...(contentType ? { "content-type": contentType } : {}),
			...(this.config.acl ? { "x-amz-acl": this.config.acl } : {}),
		};
	}

	async put(key: string, body: Uint8Array | string, contentType?: string) {
		await this.send("PUT", key, {
			body,
			headers: this.writeHeaders(contentType),
		});
	}

	async createMultipart(key: string, contentType: string) {
		const response = await this.send("POST", key, {
			query: { uploads: "" },
			headers: this.writeHeaders(contentType),
		});
		const text = await response.text();
		const match = text.match(/<UploadId>([^<]+)<\/UploadId>/);
		if (!match?.[1]) throw new Error(`no UploadId in ${text.slice(0, 200)}`);
		return match[1];
	}

	async uploadPart(
		key: string,
		uploadId: string,
		partNumber: number,
		body: Uint8Array,
		retrySignal?: AbortSignal,
		onRetryBackoff?: (delayMs: number, signal?: AbortSignal) => void,
	) {
		const response = await this.send("PUT", key, {
			query: { partNumber: String(partNumber), uploadId },
			body,
			retrySignal,
			onRetryBackoff,
		});
		const etag = response.headers.get("etag");
		await drainResponseBody(response);
		if (!etag) throw new Error(`no ETag for part ${partNumber}`);
		return etag;
	}

	/**
	 * A part copied server side from another object; `source` must be readable
	 * with this client's credentials.
	 */
	async uploadPartCopy(
		key: string,
		uploadId: string,
		partNumber: number,
		source: { bucket: string; key: string },
	) {
		const response = await this.send("PUT", key, {
			query: { partNumber: String(partNumber), uploadId },
			headers: {
				"x-amz-copy-source": `/${source.bucket}/${encodeKey(source.key)}`,
			},
		});
		// A copy can fail after S3 has already answered 200.
		const text = await response.text();
		const etag = text.match(/<ETag>([^<]+)<\/ETag>/)?.[1];
		if (!etag || text.includes("<Error>")) {
			throw new Error(
				`S3 copy of ${source.key} into part ${partNumber} failed: ${text.slice(0, 200)}`,
			);
		}
		return decodeXml(etag);
	}

	sharesStoreWith(other: S3) {
		return (
			this.config.endpoint === other.config.endpoint &&
			this.config.region === other.config.region
		);
	}

	/**
	 * With `ifNoneMatch`, S3 refuses to replace an existing object: returns
	 * false (412, or 409 while another completion races this one).
	 */
	async completeMultipart(
		key: string,
		uploadId: string,
		parts: { partNumber: number; etag: string }[],
		options: { ifNoneMatch?: boolean } = {},
	) {
		const body = `<CompleteMultipartUpload>${parts
			.sort((a, b) => a.partNumber - b.partNumber)
			.map(
				(part) =>
					`<Part><PartNumber>${part.partNumber}</PartNumber><ETag>${part.etag}</ETag></Part>`,
			)
			.join("")}</CompleteMultipartUpload>`;
		const response = await this.send("POST", key, {
			query: { uploadId },
			body,
			headers: {
				"content-type": "application/xml",
				...(options.ifNoneMatch ? { "if-none-match": "*" } : {}),
			},
			expect: options.ifNoneMatch ? [200, 409, 412] : undefined,
		});
		if (response.status === 409 || response.status === 412) return false;
		const text = await response.text();
		if (text.includes("<Error>")) {
			throw new Error(`complete multipart failed: ${text.slice(0, 300)}`);
		}
		return true;
	}

	async listParts(key: string, uploadId: string) {
		const parts: { partNumber: number; etag: string; size: number }[] = [];
		let marker = "0";
		for (;;) {
			const response = await this.send("GET", key, {
				query: { uploadId, "max-parts": "1000", "part-number-marker": marker },
			});
			const text = await response.text();
			for (const match of text.matchAll(/<Part>([\s\S]*?)<\/Part>/g)) {
				const body = match[1] ?? "";
				parts.push({
					partNumber: Number(
						body.match(/<PartNumber>(\d+)<\/PartNumber>/)?.[1],
					),
					etag: decodeXml(body.match(/<ETag>([^<]+)<\/ETag>/)?.[1] ?? ""),
					size: Number(body.match(/<Size>(\d+)<\/Size>/)?.[1]),
				});
			}
			const next = text.match(
				/<NextPartNumberMarker>(\d+)<\/NextPartNumberMarker>/,
			)?.[1];
			if (!/<IsTruncated>true<\/IsTruncated>/.test(text) || !next) break;
			marker = next;
		}
		return parts;
	}

	/**
	 * Uploads a local file into `key` via bounded-concurrency multipart parts
	 * (default 16 MiB, scaling up to stay within S3's 10,000-part limit). With
	 * `ifNoneMatch` an object already there wins and is kept. Returns the stored
	 * object's size.
	 */
	async uploadFile(
		key: string,
		path: string,
		contentType: string,
		options: UploadFileOptions = {},
	) {
		const file = Bun.file(path);
		const size = (await file.stat()).size;
		const partSize = uploadPartSize(size, options.partSize);
		const concurrency = resolveUploadConcurrency(options.concurrency);
		const partCount = size === 0 ? 1 : Math.ceil(size / partSize);
		const uploadId = await this.createMultipart(key, contentType);
		const retryController = new AbortController();
		let failed = false;
		let firstError: unknown;
		const parts: { partNumber: number; etag: string }[] = new Array(partCount);
		let nextIndex = 0;

		const uploadWorker = async () => {
			while (!failed) {
				const index = nextIndex++;
				if (index >= partCount) return;
				try {
					const start = index * partSize;
					const end = Math.min(size, start + partSize);
					const body = new Uint8Array(
						await file.slice(start, end).arrayBuffer(),
					);
					if (body.byteLength !== end - start) {
						throw new Error(
							`short read ${path} ${start}-${end}: ${body.byteLength}`,
						);
					}
					if (failed) return;
					const partNumber = index + 1;
					const etag = await this.uploadPart(
						key,
						uploadId,
						partNumber,
						body,
						retryController.signal,
						options.onRetryBackoff,
					);
					parts[index] = { partNumber, etag };
				} catch (error) {
					if (!failed) {
						failed = true;
						firstError = error;
						retryController.abort();
					}
					return;
				}
			}
		};

		try {
			const workerCount = Math.min(concurrency, partCount);
			await Promise.all(
				Array.from({ length: workerCount }, () => uploadWorker()),
			);
			if (failed) throw firstError;
			if (
				await this.completeMultipart(key, uploadId, parts, {
					ifNoneMatch: options.ifNoneMatch,
				})
			) {
				return size;
			}
		} catch (error) {
			await this.abortMultipart(key, uploadId).catch(() => {});
			throw error;
		}
		await this.abortMultipart(key, uploadId).catch(() => {});
		const existing = await this.head(key);
		if (!existing) throw new Error(`${key} was being written concurrently`);
		return existing.size;
	}

	async abortMultipart(key: string, uploadId: string) {
		await this.send("DELETE", key, {
			query: { uploadId },
			expect: [204, 200, 404],
		});
	}

	async list(prefix: string) {
		const keys: { key: string; size: number; modifiedAt: number }[] = [];
		let token: string | undefined;
		do {
			const query: Record<string, string> = { "list-type": "2", prefix };
			if (token) query["continuation-token"] = token;
			const response = await this.send("GET", "", { query });
			const text = await response.text();
			for (const match of text.matchAll(/<Contents>([\s\S]*?)<\/Contents>/g)) {
				const body = match[1] ?? "";
				keys.push({
					key: decodeXml(body.match(/<Key>([^<]+)<\/Key>/)?.[1] ?? ""),
					size: Number(body.match(/<Size>(\d+)<\/Size>/)?.[1]),
					modifiedAt: Date.parse(
						body.match(/<LastModified>([^<]+)<\/LastModified>/)?.[1] ?? "",
					),
				});
			}
			token = text.match(
				/<NextContinuationToken>([^<]+)<\/NextContinuationToken>/,
			)?.[1];
		} while (token);
		return keys;
	}

	async delete(key: string) {
		await this.send("DELETE", key, { expect: [204, 200, 404] });
	}
}

const XML_ENTITIES: Record<string, string> = {
	amp: "&",
	lt: "<",
	gt: ">",
	quot: '"',
	apos: "'",
};

export function decodeXml(value: string) {
	return value.replace(
		/&(amp|lt|gt|quot|apos);/g,
		(entity, name: string) => XML_ENTITIES[name] ?? entity,
	);
}
