import { createHash, createHmac } from "node:crypto";
import type * as S3 from "@aws-sdk/client-s3";
import type { DateInput, RequestPresigningArguments } from "@smithy/types";

const MAX_PRESIGN_EXPIRES_SECONDS = 604_800;
const SDK_DEFAULT_PRESIGN_EXPIRES_SECONDS = 900;
const SIGV4_DEFAULT_PRESIGN_EXPIRES_SECONDS = 3600;
const UNSIGNED_PAYLOAD = "UNSIGNED-PAYLOAD";
const EMPTY_CRC32_BASE64 = "AAAAAA%3D%3D";
const DEFAULT_CHECKSUM_MODE = "WHEN_SUPPORTED";
const DEFAULT_SIGNING_NAME = "s3";

type ResolvedBucketEndpoint = {
	origin: string;
	host: string;
	basePath: string;
	signingRegion: string;
	signingName: string;
};

type ChecksumModes = {
	request: string;
	response: string;
};

type CachedSigningKey = {
	accessKeyId: string;
	secretAccessKey: string;
	dateStamp: string;
	region: string;
	name: string;
	key: Buffer;
};

type ClientSigningCache = {
	endpoints: Map<string, Promise<ResolvedBucketEndpoint | null>>;
	resolvedEndpoints: Map<string, ResolvedBucketEndpoint | null>;
	checksums?: Promise<ChecksumModes | null>;
	resolvedChecksums?: ChecksumModes | null;
	signingKey?: CachedSigningKey;
};

const clientCaches = new WeakMap<S3.S3Client, ClientSigningCache>();

const getClientCache = (client: S3.S3Client): ClientSigningCache => {
	let cache = clientCaches.get(client);
	if (!cache) {
		cache = { endpoints: new Map(), resolvedEndpoints: new Map() };
		clientCaches.set(client, cache);
	}
	return cache;
};

const encodeUri = (value: string) =>
	encodeURIComponent(value).replace(
		/[!'()*]/g,
		(char) => `%${char.charCodeAt(0).toString(16).toUpperCase()}`,
	);

const encodeUriPath = (key: string) => {
	let encoded = "";
	let start = 0;
	for (let i = 0; i <= key.length; i++) {
		if (i === key.length || key.charCodeAt(i) === 47) {
			if (start > 0) encoded += "/";
			if (i > start) encoded += encodeUri(key.slice(start, i));
			start = i + 1;
		}
	}
	return encoded;
};

const pad2 = (value: number) => (value < 10 ? `0${value}` : `${value}`);

const formatAmzDate = (date: Date) => {
	const year = date.getUTCFullYear();
	const month = pad2(date.getUTCMonth() + 1);
	const day = pad2(date.getUTCDate());
	const hours = pad2(date.getUTCHours());
	const minutes = pad2(date.getUTCMinutes());
	const seconds = pad2(date.getUTCSeconds());
	const dateStamp = `${year}${month}${day}`;
	return {
		dateStamp,
		amzDate: `${dateStamp}T${hours}${minutes}${seconds}Z`,
	};
};

const parseSigningDate = (value: DateInput | undefined): Date | null => {
	if (value === undefined) return new Date();
	if (typeof value === "number") {
		const date = new Date(value * 1000);
		return Number.isNaN(date.getTime()) ? null : date;
	}
	if (typeof value === "string") {
		const numeric = Number(value);
		const date = numeric ? new Date(numeric * 1000) : new Date(value);
		return Number.isNaN(date.getTime()) ? null : date;
	}
	if (value instanceof Date) {
		return Number.isNaN(value.getTime()) ? null : value;
	}
	return null;
};

const hmacSha256 = (key: string | Buffer, data: string) =>
	createHmac("sha256", key).update(data).digest();

const sha256Hex = (data: string) =>
	createHash("sha256").update(data).digest("hex");

const getSigningKey = (
	cache: ClientSigningCache,
	accessKeyId: string,
	secretAccessKey: string,
	dateStamp: string,
	region: string,
	name: string,
): Buffer => {
	const existing = cache.signingKey;
	if (
		existing &&
		existing.accessKeyId === accessKeyId &&
		existing.secretAccessKey === secretAccessKey &&
		existing.dateStamp === dateStamp &&
		existing.region === region &&
		existing.name === name
	) {
		return existing.key;
	}
	const kDate = hmacSha256(`AWS4${secretAccessKey}`, dateStamp);
	const kRegion = hmacSha256(kDate, region);
	const kService = hmacSha256(kRegion, name);
	const key = hmacSha256(kService, "aws4_request");
	cache.signingKey = {
		accessKeyId,
		secretAccessKey,
		dateStamp,
		region,
		name,
		key,
	};
	return key;
};

const resolveBooleanFlag = async (
	value: boolean | (() => Promise<boolean | undefined>) | undefined,
): Promise<boolean> => {
	if (typeof value === "function") return Boolean(await value());
	return Boolean(value);
};

const resolveBucketEndpoint = async (
	client: S3.S3Client,
	bucket: string,
): Promise<ResolvedBucketEndpoint | null> => {
	if (!bucket || bucket.endsWith("--x-s3")) return null;
	const config = client.config;
	if (
		config.useAccelerateEndpoint ||
		config.bucketEndpoint ||
		(await resolveBooleanFlag(config.useArnRegion)) ||
		(await resolveBooleanFlag(config.useDualstackEndpoint)) ||
		(await resolveBooleanFlag(config.useFipsEndpoint))
	) {
		return null;
	}

	const region = await config.region();
	const forcePathStyle = Boolean(config.forcePathStyle);
	let endpointUrl: string | undefined;
	if (config.endpoint) {
		const configured = await config.endpoint();
		if (
			configured.query !== undefined ||
			(configured.protocol !== "https:" && configured.protocol !== "http:")
		) {
			return null;
		}
		const port = configured.port ? `:${configured.port}` : "";
		const path = configured.path === "/" ? "" : configured.path;
		endpointUrl = `${configured.protocol}//${configured.hostname}${port}${path}`;
	}

	const resolved = config.endpointProvider(
		{
			Bucket: bucket,
			Region: region,
			ForcePathStyle: forcePathStyle,
			...(endpointUrl ? { Endpoint: endpointUrl } : {}),
		},
		{ logger: config.logger },
	);

	if (
		(resolved.url.protocol !== "https:" && resolved.url.protocol !== "http:") ||
		resolved.url.search !== "" ||
		resolved.url.hash !== "" ||
		(resolved.headers && Object.keys(resolved.headers).length > 0)
	) {
		return null;
	}

	const authSchemes = resolved.properties?.authSchemes as
		| ReadonlyArray<{
				name?: string;
				signingRegion?: string;
				signingName?: string;
		  }>
		| undefined;
	const primaryScheme = authSchemes?.[0];
	if (primaryScheme && primaryScheme.name !== "sigv4") {
		return null;
	}

	const pathname = resolved.url.pathname;
	const basePath = pathname.endsWith("/") ? pathname.slice(0, -1) : pathname;
	return {
		origin: resolved.url.origin,
		host: resolved.url.host,
		basePath,
		signingRegion: primaryScheme?.signingRegion ?? region,
		signingName: primaryScheme?.signingName ?? DEFAULT_SIGNING_NAME,
	};
};

const getBucketEndpoint = (
	client: S3.S3Client,
	cache: ClientSigningCache,
	bucket: string,
) => {
	let entry = cache.endpoints.get(bucket);
	if (!entry) {
		entry = resolveBucketEndpoint(client, bucket)
			.catch(() => null)
			.then((value) => {
				cache.resolvedEndpoints.set(bucket, value);
				return value;
			});
		cache.endpoints.set(bucket, entry);
	}
	return entry;
};

const getChecksumModes = (
	client: S3.S3Client,
	cache: ClientSigningCache,
): Promise<ChecksumModes | null> => {
	if (!cache.checksums) {
		cache.checksums = Promise.all([
			client.config.requestChecksumCalculation(),
			client.config.responseChecksumValidation(),
		])
			.then(([request, response]) => {
				const value = { request, response };
				cache.resolvedChecksums = value;
				return value;
			})
			.catch(() => {
				cache.resolvedChecksums = null;
				return null;
			});
	}
	return cache.checksums;
};

const canonicalizeHeaderValue = (value: string) =>
	value.trim().replace(/\s+/g, " ");

const parseSigningArgs = (
	signingArgs: RequestPresigningArguments | undefined,
	defaultExpiresIn: number,
	allowSignedContentType: boolean,
): {
	expiresIn: number;
	signingDate: Date;
	signContentType: boolean;
} | null => {
	let expiresIn =
		signingArgs === undefined
			? defaultExpiresIn
			: SDK_DEFAULT_PRESIGN_EXPIRES_SECONDS;
	let signingDateInput: DateInput | undefined;
	let signContentType = false;

	if (signingArgs) {
		for (const key of Object.keys(signingArgs)) {
			const value = signingArgs[key as keyof RequestPresigningArguments];
			if (key === "expiresIn") {
				if (value === undefined) {
					expiresIn = SIGV4_DEFAULT_PRESIGN_EXPIRES_SECONDS;
					continue;
				}
				if (typeof value !== "number") return null;
				expiresIn = value;
				continue;
			}
			if (value === undefined) continue;
			if (key === "signingDate") {
				signingDateInput = value as DateInput;
			} else if (key === "signableHeaders") {
				if (!(value instanceof Set)) return null;
				if (value.size === 0) continue;
				if (
					allowSignedContentType &&
					value.size === 1 &&
					value.has("content-type")
				) {
					signContentType = true;
				} else {
					return null;
				}
			} else {
				return null;
			}
		}
	}

	if (
		!Number.isInteger(expiresIn) ||
		expiresIn < 0 ||
		expiresIn > MAX_PRESIGN_EXPIRES_SECONDS
	) {
		return null;
	}

	const signingDate = parseSigningDate(signingDateInput);
	if (!signingDate) return null;

	return { expiresIn, signingDate, signContentType };
};

const hasOnlyAllowedKeys = (
	record: Record<string, unknown> | undefined,
	allowed: ReadonlySet<string>,
): boolean => {
	if (!record) return true;
	for (const key of Object.keys(record)) {
		if (record[key] !== undefined && !allowed.has(key)) return false;
	}
	return true;
};

const PUT_ALLOWED_KEYS = new Set([
	"ContentType",
	"CacheControl",
	"ContentLength",
]);
const UPLOAD_PART_ALLOWED_KEYS = new Set(["ContentMD5"]);

const signRequest = async ({
	client,
	bucket,
	key,
	method,
	defaultExpiresIn,
	signingArgs,
	allowSignedContentType,
	extraHeaders,
	suffixQuery,
}: {
	client: S3.S3Client;
	bucket: string;
	key: string;
	method: "GET" | "PUT";
	defaultExpiresIn: number;
	signingArgs: RequestPresigningArguments | undefined;
	allowSignedContentType: boolean;
	extraHeaders: ReadonlyArray<readonly [string, string]>;
	suffixQuery: string;
}): Promise<string | null> => {
	if (
		signingArgs?.signingDate === undefined &&
		client.config.systemClockOffset
	) {
		return null;
	}
	const parsed = parseSigningArgs(
		signingArgs,
		defaultExpiresIn,
		allowSignedContentType,
	);
	if (!parsed) return null;

	const cache = getClientCache(client);
	let endpoint = cache.resolvedEndpoints.get(bucket);
	let checksums = cache.resolvedChecksums;
	if (endpoint === null || checksums === null) return null;
	let credentials: Awaited<ReturnType<S3.S3Client["config"]["credentials"]>>;
	if (endpoint !== undefined && checksums !== undefined) {
		credentials = await client.config.credentials();
	} else {
		[endpoint, checksums, credentials] = await Promise.all([
			getBucketEndpoint(client, cache, bucket),
			getChecksumModes(client, cache),
			client.config.credentials(),
		]);
	}
	if (
		!endpoint ||
		!checksums ||
		checksums.request !== DEFAULT_CHECKSUM_MODE ||
		checksums.response !== DEFAULT_CHECKSUM_MODE
	) {
		return null;
	}

	const { dateStamp, amzDate } = formatAmzDate(parsed.signingDate);
	const scope = `${dateStamp}/${endpoint.signingRegion}/${endpoint.signingName}/aws4_request`;
	const credentialParam = encodeUri(`${credentials.accessKeyId}/${scope}`);

	let signedHeaders = "host";
	let canonicalHeaders = `host:${endpoint.host}\n`;
	if (extraHeaders.length > 0) {
		const allHeaders: Array<readonly [string, string]> = [
			...extraHeaders,
			["host", endpoint.host],
		];
		allHeaders.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
		signedHeaders = allHeaders.map((entry) => entry[0]).join(";");
		canonicalHeaders = allHeaders
			.map((entry) => `${entry[0]}:${entry[1]}\n`)
			.join("");
	}

	const encodedSignedHeaders = encodeUri(signedHeaders);
	const tokenPart = credentials.sessionToken
		? `&X-Amz-Security-Token=${encodeUri(credentials.sessionToken)}`
		: "";
	const prefixQuery = `X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Content-Sha256=${UNSIGNED_PAYLOAD}&X-Amz-Credential=${credentialParam}&X-Amz-Date=${amzDate}&X-Amz-Expires=${parsed.expiresIn}${tokenPart}`;
	const trailingQuery = `X-Amz-SignedHeaders=${encodedSignedHeaders}&${suffixQuery}`;
	const encodedPath = `${endpoint.basePath}/${encodeUriPath(key)}`;
	const canonicalRequest = `${method}\n${encodedPath}\n${prefixQuery}&${trailingQuery}\n${canonicalHeaders}\n${signedHeaders}\n${UNSIGNED_PAYLOAD}`;
	const stringToSign = `AWS4-HMAC-SHA256\n${amzDate}\n${scope}\n${sha256Hex(canonicalRequest)}`;
	const signingKey = getSigningKey(
		cache,
		credentials.accessKeyId,
		credentials.secretAccessKey,
		dateStamp,
		endpoint.signingRegion,
		endpoint.signingName,
	);
	const signature = hmacSha256(signingKey, stringToSign).toString("hex");
	return `${endpoint.origin}${encodedPath}?${prefixQuery}&X-Amz-Signature=${signature}&${trailingQuery}`;
};

export const tryFastPresignGetObject = (
	client: S3.S3Client,
	bucket: string,
	key: string,
	defaultExpiresIn: number,
	signingArgs?: RequestPresigningArguments,
	responseContentDisposition?: string,
) =>
	signRequest({
		client,
		bucket,
		key,
		method: "GET",
		defaultExpiresIn,
		signingArgs,
		allowSignedContentType: false,
		extraHeaders: [],
		suffixQuery:
			responseContentDisposition !== undefined
				? `response-content-disposition=${encodeUri(responseContentDisposition)}&x-amz-checksum-mode=ENABLED&x-id=GetObject`
				: "x-amz-checksum-mode=ENABLED&x-id=GetObject",
	});

export const tryFastPresignPutObject = (
	client: S3.S3Client,
	bucket: string,
	key: string,
	defaultExpiresIn: number,
	args?: Omit<S3.PutObjectRequest, "Key" | "Bucket">,
	signingArgs?: RequestPresigningArguments,
): Promise<string | null> => {
	if (!hasOnlyAllowedKeys(args as Record<string, unknown>, PUT_ALLOWED_KEYS)) {
		return Promise.resolve(null);
	}
	const extraHeaders: Array<readonly [string, string]> = [];
	if (args?.ContentLength !== undefined) {
		if (
			typeof args.ContentLength !== "number" ||
			!Number.isFinite(args.ContentLength) ||
			args.ContentLength < 0
		) {
			return Promise.resolve(null);
		}
		extraHeaders.push(["content-length", String(args.ContentLength)]);
	}
	const hasContentType = args?.ContentType !== undefined;
	const signableHeaders = signingArgs?.signableHeaders;
	if (
		hasContentType &&
		signableHeaders instanceof Set &&
		signableHeaders.size === 1 &&
		signableHeaders.has("content-type")
	) {
		extraHeaders.push([
			"content-type",
			canonicalizeHeaderValue(args.ContentType as string),
		]);
	}
	return signRequest({
		client,
		bucket,
		key,
		method: "PUT",
		defaultExpiresIn,
		signingArgs,
		allowSignedContentType: hasContentType,
		extraHeaders,
		suffixQuery: `x-amz-checksum-crc32=${EMPTY_CRC32_BASE64}&x-amz-sdk-checksum-algorithm=CRC32&x-id=PutObject`,
	});
};

export const tryFastPresignUploadPart = (
	client: S3.S3Client,
	bucket: string,
	key: string,
	uploadId: string,
	partNumber: number,
	defaultExpiresIn: number,
	args?: Omit<
		S3.UploadPartCommandInput,
		"Key" | "Bucket" | "PartNumber" | "UploadId"
	>,
	signingArgs?: RequestPresigningArguments,
): Promise<string | null> => {
	if (
		!Number.isInteger(partNumber) ||
		partNumber < 1 ||
		!hasOnlyAllowedKeys(
			args as Record<string, unknown>,
			UPLOAD_PART_ALLOWED_KEYS,
		)
	) {
		return Promise.resolve(null);
	}
	const extraHeaders: Array<readonly [string, string]> = [];
	if (args?.ContentMD5 !== undefined) {
		extraHeaders.push([
			"content-md5",
			canonicalizeHeaderValue(args.ContentMD5),
		]);
	}
	return signRequest({
		client,
		bucket,
		key,
		method: "PUT",
		defaultExpiresIn,
		signingArgs,
		allowSignedContentType: false,
		extraHeaders,
		suffixQuery: `partNumber=${partNumber}&uploadId=${encodeUri(uploadId)}&x-amz-checksum-crc32=${EMPTY_CRC32_BASE64}&x-amz-sdk-checksum-algorithm=CRC32&x-id=UploadPart`,
	});
};
