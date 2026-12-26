import { Readable } from "node:stream";
import * as S3 from "@aws-sdk/client-s3";
import {
	createPresignedPost,
	type PresignedPostOptions,
} from "@aws-sdk/s3-presigned-post";
import * as S3Presigner from "@aws-sdk/s3-request-presigner";
import { S3Error } from "@cap/web-domain";
import * as HttpServerRequest from "@effect/platform/HttpServerRequest";
import type { RequestPresigningArguments } from "@smithy/types";
import { type Cause, Effect, Option, Stream } from "effect";

import { attachmentContentDisposition } from "../Storage/content-disposition.ts";
import { S3BucketClientProvider } from "./S3BucketClientProvider.ts";

const DEFAULT_PRESIGNED_GET_EXPIRES_SECONDS = 3600;
const DEFAULT_PRESIGNED_PUT_EXPIRES_SECONDS = 3600;
const localHostnames = new Set([
	"0.0.0.0",
	"127.0.0.1",
	"[::1]",
	"::1",
	"localhost",
]);

type NodeReadableWebStream = Parameters<typeof Readable.fromWeb>[0];

const isPrivateNetworkHostname = (hostname: string) => {
	if (hostname.endsWith(".local")) return true;

	const octets = hostname.split(".").map(Number);
	if (
		octets.length !== 4 ||
		octets.some((octet) => !Number.isInteger(octet) || octet < 0 || octet > 255)
	) {
		return false;
	}

	return (
		octets[0] === 10 ||
		(octets[0] === 172 && (octets[1] ?? 0) >= 16 && (octets[1] ?? 0) <= 31) ||
		(octets[0] === 192 && octets[1] === 168)
	);
};

export const getRequestAccessibleS3Endpoint = (
	publicEndpoint: string,
	requestUrl: string,
) => {
	try {
		const endpoint = new URL(publicEndpoint);
		const request = new URL(requestUrl);
		if (
			!localHostnames.has(endpoint.hostname) ||
			!isPrivateNetworkHostname(request.hostname)
		) {
			return null;
		}

		endpoint.hostname = request.hostname;
		return endpoint.toString().replace(/\/$/, "");
	} catch {
		return null;
	}
};

const wrapS3Promise = <T>(
	promise: Promise<T> | Effect.Effect<Promise<T>, Cause.UnknownException>,
	operation?: "HeadObject",
): Effect.Effect<T, S3Error, never> =>
	Effect.gen(function* () {
		if (promise instanceof Promise) {
			return yield* Effect.tryPromise({
				try: () => promise,
				catch: (cause) => new S3Error({ cause }),
			});
		}

		return yield* promise.pipe(
			Effect.flatMap((cbResult) =>
				Effect.tryPromise({
					try: () => cbResult,
					catch: (cause) => new S3Error({ cause }),
				}).pipe(
					Effect.tapError((error) => {
						const cause = error.cause;
						if (
							operation === "HeadObject" &&
							cause instanceof S3.S3ServiceException &&
							cause.$metadata.httpStatusCode === 404
						) {
							return Effect.logDebug(error);
						}
						return Effect.logError(error);
					}),
				),
			),
		);
	}).pipe(
		Effect.catchTag("UnknownException", (cause) =>
			Effect.fail(new S3Error({ cause })),
		),
	);

export type ConditionalWriteOptions = {
	// Some S3-compatible providers reject If-None-Match with 501 NotImplemented, which
	// fails the write every time. Only callers whose key is unique to the attempt and
	// whose object is verified afterwards opt in to one retry without the header.
	retryWithoutUnsupportedIfNoneMatch?: boolean;
	// Otherwise the SDK keeps sending and retrying after the caller stops waiting. Only
	// callers that also delete a write S3 had already accepted opt in.
	abortOnInterrupt?: boolean;
};

const sendWrite = <T>(
	getClient: Effect.Effect<S3.S3Client, Cause.UnknownException>,
	send: (
		client: S3.S3Client,
		request?: { abortSignal: AbortSignal },
	) => Promise<T>,
	options: ConditionalWriteOptions | undefined,
): Effect.Effect<T, S3Error> =>
	options?.abortOnInterrupt
		? getClient.pipe(
				Effect.mapError((cause) => new S3Error({ cause })),
				Effect.flatMap((client) =>
					Effect.tryPromise({
						try: (abortSignal) => send(client, { abortSignal }),
						catch: (cause) => new S3Error({ cause }),
					}).pipe(Effect.tapError(Effect.logError)),
				),
			)
		: wrapS3Promise(getClient.pipe(Effect.map((client) => send(client))));

const isUnsupportedIfNoneMatch = (error: S3Error) => {
	const cause = error.cause;
	if (typeof cause !== "object" || cause === null) return false;
	const record = cause as {
		name?: unknown;
		Code?: unknown;
		Header?: unknown;
		$metadata?: { httpStatusCode?: unknown };
	};
	return (
		record.$metadata?.httpStatusCode === 501 &&
		(record.name === "NotImplemented" || record.Code === "NotImplemented") &&
		(record.Header === undefined ||
			(typeof record.Header === "string" &&
				record.Header.toLowerCase() === "if-none-match"))
	);
};

const withoutUnsupportedIfNoneMatch = <
	Args extends { IfNoneMatch?: string },
	T,
>(
	args: Args | undefined,
	send: (args: Args | undefined) => Effect.Effect<T, S3Error>,
	operation: string,
	options: ConditionalWriteOptions | undefined,
) =>
	send(args).pipe(
		Effect.catchIf(
			(error) =>
				options?.retryWithoutUnsupportedIfNoneMatch === true &&
				args?.IfNoneMatch !== undefined &&
				isUnsupportedIfNoneMatch(error),
			() => {
				const { IfNoneMatch: _ignored, ...unconditional } = args as Args;
				return Effect.logWarning(
					"Storage provider does not support If-None-Match; retrying without it",
				).pipe(
					Effect.annotateLogs({ operation }),
					Effect.zipRight(send(unconditional as Args)),
				);
			},
		),
	);

export const createS3BucketAccess = Effect.gen(function* () {
	const provider = yield* S3BucketClientProvider;
	let requestAccessiblePublicClient: {
		endpoint: string;
		client: S3.S3Client;
	} | null = null;
	const getPublicSigningClient = provider.getPublic.pipe(
		Effect.flatMap((client) =>
			Effect.serviceOption(HttpServerRequest.HttpServerRequest).pipe(
				Effect.flatMap(
					Option.match({
						onNone: () => Effect.succeed(client),
						onSome: (request) =>
							Effect.tryPromise({
								try: async () => {
									const endpointProvider = client.config.endpoint;
									if (!endpointProvider) return client;

									const configuredEndpoint = await endpointProvider();
									const configuredEndpointUrl = new URL(
										`${configuredEndpoint.protocol}//${configuredEndpoint.hostname}`,
									);
									if (configuredEndpoint.port) {
										configuredEndpointUrl.port = String(
											configuredEndpoint.port,
										);
									}
									configuredEndpointUrl.pathname = configuredEndpoint.path;
									const endpoint = getRequestAccessibleS3Endpoint(
										configuredEndpointUrl.toString(),
										request.originalUrl,
									);
									if (!endpoint) return client;

									if (requestAccessiblePublicClient?.endpoint === endpoint) {
										return requestAccessiblePublicClient.client;
									}

									const requestClient = new S3.S3Client({
										credentials: client.config.credentials,
										endpoint,
										forcePathStyle: client.config.forcePathStyle,
										region: client.config.region,
									});
									requestAccessiblePublicClient?.client.destroy();
									requestAccessiblePublicClient = {
										client: requestClient,
										endpoint,
									};
									return requestClient;
								},
								catch: (cause) => new S3Error({ cause }),
							}),
					}),
				),
			),
		),
	);
	const withPublicSigningClient = <T>(
		use: (client: S3.S3Client) => Promise<T>,
	) =>
		getPublicSigningClient.pipe(
			Effect.flatMap((client) =>
				Effect.tryPromise({
					try: () => use(client),
					catch: (cause) => new S3Error({ cause }),
				}),
			),
		);

	return {
		bucketName: provider.bucket,
		isPathStyle: provider.isPathStyle,
		getSignedObjectUrl: (
			key: string,
			signingArgs?: RequestPresigningArguments,
		) =>
			withPublicSigningClient((client) =>
				S3Presigner.getSignedUrl(
					client,
					new S3.GetObjectCommand({ Bucket: provider.bucket, Key: key }),
					signingArgs ?? {
						expiresIn: DEFAULT_PRESIGNED_GET_EXPIRES_SECONDS,
					},
				),
			).pipe(Effect.withSpan("getSignedObjectUrl")),
		getSignedDownloadUrl: (
			key: string,
			fileName: string,
			signingArgs?: RequestPresigningArguments,
		) =>
			withPublicSigningClient((client) =>
				S3Presigner.getSignedUrl(
					client,
					new S3.GetObjectCommand({
						Bucket: provider.bucket,
						Key: key,
						ResponseContentDisposition: attachmentContentDisposition(fileName),
					}),
					signingArgs ?? {
						expiresIn: DEFAULT_PRESIGNED_GET_EXPIRES_SECONDS,
					},
				),
			).pipe(Effect.withSpan("getSignedDownloadUrl")),
		getInternalSignedObjectUrl: (
			key: string,
			signingArgs?: RequestPresigningArguments,
		) =>
			wrapS3Promise(
				provider.getInternal.pipe(
					Effect.map((client) =>
						S3Presigner.getSignedUrl(
							client,
							new S3.GetObjectCommand({ Bucket: provider.bucket, Key: key }),
							signingArgs ?? {
								expiresIn: DEFAULT_PRESIGNED_GET_EXPIRES_SECONDS,
							},
						),
					),
				),
			).pipe(Effect.withSpan("getInternalSignedObjectUrl")),
		getObject: (key: string) =>
			wrapS3Promise(
				provider.getInternal.pipe(
					Effect.map(async (client) => {
						const a = await client
							.send(
								new S3.GetObjectCommand({
									Bucket: provider.bucket,
									Key: key,
								}),
							)
							.then((resp) => resp.Body?.transformToString())
							.catch((e) => {
								if (e instanceof S3.NoSuchKey) {
									return null;
								} else {
									throw e;
								}
							});
						return Option.fromNullable(a);
					}),
				),
			),
		listObjects: (config: {
			prefix?: string;
			maxKeys?: number;
			continuationToken?: string;
		}) =>
			wrapS3Promise(
				provider.getInternal.pipe(
					Effect.map((client) =>
						client.send(
							new S3.ListObjectsV2Command({
								Bucket: provider.bucket,
								Prefix: config?.prefix,
								MaxKeys: config?.maxKeys,
								ContinuationToken: config?.continuationToken,
							}),
						),
					),
				),
			),
		headObject: (key: string) =>
			wrapS3Promise(
				provider.getInternal.pipe(
					Effect.map((client) =>
						client.send(
							new S3.HeadObjectCommand({ Bucket: provider.bucket, Key: key }),
						),
					),
				),
				"HeadObject",
			),
		getObjectWithETag: (key: string) =>
			wrapS3Promise(
				provider.getInternal.pipe(
					Effect.map(async (client) => {
						const response = await client
							.send(
								new S3.GetObjectCommand({ Bucket: provider.bucket, Key: key }),
							)
							.catch((e) => {
								if (e instanceof S3.NoSuchKey) return null;
								throw e;
							});
						const body = await response?.Body?.transformToString();
						return body === undefined
							? Option.none()
							: Option.some({ body, eTag: response?.ETag });
					}),
				),
			),
		putObject: <E>(
			key: string,
			body: string | Uint8Array | ArrayBuffer | Stream.Stream<Uint8Array, E>,
			fields?: {
				contentType?: string;
				contentLength?: number;
				ifMatch?: string;
				ifNoneMatch?: string;
			},
		) =>
			wrapS3Promise(
				provider.getInternal.pipe(
					Effect.flatMap((client) =>
						Effect.gen(function* () {
							let _body: S3.PutObjectCommandInput["Body"];

							if (typeof body === "string" || body instanceof Uint8Array) {
								_body = body;
							} else if (body instanceof ArrayBuffer) {
								_body = new Uint8Array(body);
							} else {
								_body = body.pipe(
									Stream.toReadableStreamRuntime(yield* Effect.runtime()),
									(s) =>
										Readable.fromWeb(s as unknown as NodeReadableWebStream),
								);
							}

							return client.send(
								new S3.PutObjectCommand({
									Bucket: provider.bucket,
									Key: key,
									Body: _body,
									ContentType: fields?.contentType,
									ContentLength: fields?.contentLength,
									IfMatch: fields?.ifMatch,
									IfNoneMatch: fields?.ifNoneMatch,
								}),
							);
						}),
					),
				),
			).pipe(
				Effect.withSpan("S3BucketAccess.putObject", { attributes: { key } }),
			),
		/** Copy an object within the same bucket */
		copyObject: (
			source: string,
			key: string,
			args?: Omit<S3.CopyObjectCommandInput, "Bucket" | "CopySource" | "Key">,
			options?: ConditionalWriteOptions,
		) =>
			withoutUnsupportedIfNoneMatch(
				args,
				(input) =>
					sendWrite(
						provider.getInternal,
						(client, request) =>
							client.send(
								new S3.CopyObjectCommand({
									Bucket: provider.bucket,
									CopySource: source,
									Key: key,
									...input,
								}),
								request,
							),
						options,
					),
				"CopyObject",
				options,
			),
		deleteObject: (key: string) =>
			wrapS3Promise(
				provider.getInternal.pipe(
					Effect.map((client) =>
						client.send(
							new S3.DeleteObjectCommand({
								Bucket: provider.bucket,
								Key: key,
							}),
						),
					),
				),
			),
		deleteObjects: (objects: S3.ObjectIdentifier[]) =>
			wrapS3Promise(
				provider.getInternal.pipe(
					Effect.map((client) =>
						client.send(
							new S3.DeleteObjectsCommand({
								Bucket: provider.bucket,
								Delete: {
									Objects: objects,
								},
							}),
						),
					),
				),
			).pipe(
				Effect.flatMap((response) =>
					response.Errors?.length
						? Effect.fail(
								new S3Error({
									cause: new Error(
										`S3 rejected deletion of ${response.Errors.length} objects`,
									),
								}),
							)
						: Effect.succeed(response),
				),
				Effect.when(() => objects.length > 0),
			),
		getPresignedPutUrl: (
			key: string,
			args?: Omit<S3.PutObjectRequest, "Key" | "Bucket">,
			signingArgs?: RequestPresigningArguments,
		) =>
			withPublicSigningClient((client) =>
				S3Presigner.getSignedUrl(
					client,
					new S3.PutObjectCommand({
						Bucket: provider.bucket,
						Key: key,
						...args,
					}),
					signingArgs ?? {
						expiresIn: DEFAULT_PRESIGNED_PUT_EXPIRES_SECONDS,
					},
				),
			),
		getInternalPresignedPutUrl: (
			key: string,
			args?: Omit<S3.PutObjectRequest, "Key" | "Bucket">,
			signingArgs?: RequestPresigningArguments,
		) =>
			wrapS3Promise(
				provider.getInternal.pipe(
					Effect.map((client) =>
						S3Presigner.getSignedUrl(
							client,
							new S3.PutObjectCommand({
								Bucket: provider.bucket,
								Key: key,
								...args,
							}),
							signingArgs ?? {
								expiresIn: DEFAULT_PRESIGNED_PUT_EXPIRES_SECONDS,
							},
						),
					),
				),
			),
		getPresignedPostUrl: (
			key: string,
			args: Omit<PresignedPostOptions, "Bucket" | "Key">,
		) =>
			withPublicSigningClient((client) =>
				createPresignedPost(client, {
					...args,
					Bucket: provider.bucket,
					Key: key,
				}),
			),
		multipart: {
			create: (
				key: string,
				args?: Omit<S3.CreateMultipartUploadCommandInput, "Bucket" | "Key">,
			) =>
				wrapS3Promise(
					provider.getInternal.pipe(
						Effect.map((client) =>
							client.send(
								new S3.CreateMultipartUploadCommand({
									...args,
									Bucket: provider.bucket,
									Key: key,
								}),
							),
						),
					),
				),
			getPresignedReadPartUrl: (
				key: string,
				uploadId: string,
				partNumber: number,
				signingArgs: RequestPresigningArguments,
			) =>
				wrapS3Promise(
					provider.getInternal.pipe(
						Effect.map((client) => {
							// The installed SDK predates GetPart, so the request is a GetObject
							// for the part with GetPart's two query parameters added before it
							// is signed.
							const command = new S3.GetObjectCommand({
								Bucket: provider.bucket,
								Key: key,
								PartNumber: partNumber,
							});
							command.middlewareStack.add(
								(next) => (args) => {
									const request = args.request as {
										query?: Record<string, string | string[] | null>;
									};
									if (request.query) {
										request.query.part = "";
										request.query.uploadId = uploadId;
									}
									return next(args);
								},
								{ step: "build", name: "capGetPartQuery" },
							);
							return S3Presigner.getSignedUrl(client, command, signingArgs);
						}),
					),
				).pipe(Effect.withSpan("getPresignedReadPartUrl")),
			getPresignedUploadPartUrl: (
				key: string,
				uploadId: string,
				partNumber: number,
				args?: Omit<
					S3.UploadPartCommandInput,
					"Key" | "Bucket" | "PartNumber" | "UploadId"
				>,
			) =>
				withPublicSigningClient((client) =>
					S3Presigner.getSignedUrl(
						client,
						new S3.UploadPartCommand({
							...args,
							Bucket: provider.bucket,
							Key: key,
							UploadId: uploadId,
							PartNumber: partNumber,
						}),
						{ expiresIn: 3600 },
					),
				),
			getInternalPresignedUploadPartUrl: (
				key: string,
				uploadId: string,
				partNumber: number,
				args?: Omit<
					S3.UploadPartCommandInput,
					"Key" | "Bucket" | "PartNumber" | "UploadId"
				>,
			) =>
				wrapS3Promise(
					provider.getInternal.pipe(
						Effect.map((client) =>
							S3Presigner.getSignedUrl(
								client,
								new S3.UploadPartCommand({
									...args,
									Bucket: provider.bucket,
									Key: key,
									UploadId: uploadId,
									PartNumber: partNumber,
								}),
								{ expiresIn: 3600 },
							),
						),
					),
				),
			complete: (
				key: string,
				uploadId: string,
				args?: Omit<
					S3.CompleteMultipartUploadCommandInput,
					"Key" | "Bucket" | "UploadId"
				>,
				options?: ConditionalWriteOptions,
			) =>
				withoutUnsupportedIfNoneMatch(
					args,
					(input) =>
						sendWrite(
							provider.getInternal,
							(client, request) =>
								client.send(
									new S3.CompleteMultipartUploadCommand({
										Bucket: provider.bucket,
										Key: key,
										UploadId: uploadId,
										...input,
									}),
									request,
								),
							options,
						),
					"CompleteMultipartUpload",
					options,
				),
			listParts: (key: string, uploadId: string) =>
				Effect.gen(function* () {
					const parts: S3.Part[] = [];
					let partNumberMarker: string | undefined;
					while (true) {
						const page = yield* wrapS3Promise(
							provider.getInternal.pipe(
								Effect.map((client) =>
									client.send(
										new S3.ListPartsCommand({
											Bucket: provider.bucket,
											Key: key,
											UploadId: uploadId,
											PartNumberMarker: partNumberMarker,
										}),
									),
								),
							),
						);
						parts.push(...(page.Parts ?? []));
						const nextMarker = page.NextPartNumberMarker;
						if (
							!page.IsTruncated ||
							!nextMarker ||
							nextMarker === partNumberMarker
						)
							return parts;
						partNumberMarker = nextMarker;
					}
				}),
			listUploads: (config: {
				prefix: string;
				keyMarker?: string;
				uploadIdMarker?: string;
			}) =>
				wrapS3Promise(
					provider.getInternal.pipe(
						Effect.map((client) =>
							client.send(
								new S3.ListMultipartUploadsCommand({
									Bucket: provider.bucket,
									Prefix: config.prefix,
									KeyMarker: config.keyMarker,
									UploadIdMarker: config.uploadIdMarker,
								}),
							),
						),
					),
				),
			copyPart: (
				key: string,
				uploadId: string,
				partNumber: number,
				args: Omit<
					S3.UploadPartCopyCommandInput,
					"Key" | "Bucket" | "UploadId" | "PartNumber"
				>,
			) =>
				wrapS3Promise(
					provider.getInternal.pipe(
						Effect.map((client) =>
							client.send(
								new S3.UploadPartCopyCommand({
									Bucket: provider.bucket,
									Key: key,
									UploadId: uploadId,
									PartNumber: partNumber,
									...args,
								}),
							),
						),
					),
				),
			abort: (
				key: string,
				uploadId: string,
				args?: Omit<
					S3.AbortMultipartUploadCommandInput,
					"Key" | "Bucket" | "UploadId"
				>,
			) =>
				wrapS3Promise(
					provider.getInternal.pipe(
						Effect.map((client) =>
							client.send(
								new S3.AbortMultipartUploadCommand({
									Bucket: provider.bucket,
									Key: key,
									UploadId: uploadId,
									...args,
								}),
							),
						),
					),
				),
		},
	};
});

export type S3BucketAccess = Effect.Effect.Success<typeof createS3BucketAccess>;
