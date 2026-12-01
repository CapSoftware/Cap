import { generateKeyPairSync, verify } from "node:crypto";
import { createServer, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import {
	afterAll,
	beforeAll,
	beforeEach,
	describe,
	expect,
	it,
	vi,
} from "vitest";

const mocks = vi.hoisted(() => ({ env: {} as Record<string, string> }));

vi.mock("@cap/env", () => ({ serverEnv: () => mocks.env }));

import {
	accessToken,
	FCM_SCOPE,
	type FcmConfig,
	type FcmTransport,
	fcmConfig,
	fcmPayload,
	GOOGLE_TOKEN_URL,
	resetAccessTokenCache,
	sendFcmPushes,
	serviceAccountAssertion,
} from "@/lib/fcm";

const { privateKey, publicKey } = generateKeyPairSync("rsa", {
	modulusLength: 2048,
});
const config: FcmConfig = {
	projectId: "cap-test",
	clientEmail: "push@cap-test.iam.gserviceaccount.com",
	privateKey: privateKey.export({ type: "pkcs8", format: "pem" }).toString(),
};

const message = {
	title: "Launch demo",
	body: "Alex commented: Nice",
	capId: "cap123",
};

type Reply = { status: number; body: string } | "hang" | "reset";

const fcmError = (
	status: number,
	code: string,
	errorCode?: string,
	extra: { message?: string; details?: unknown[] } = {},
): Reply => ({
	status,
	body: JSON.stringify({
		error: {
			code: status,
			message: extra.message ?? "Request failed.",
			status: code,
			details: [
				...(errorCode
					? [
							{
								"@type": "type.googleapis.com/google.firebase.fcm.v1.FcmError",
								errorCode,
							},
						]
					: []),
				...(extra.details ?? []),
			],
		},
	}),
});

const badRequest = (field: string) => ({
	"@type": "type.googleapis.com/google.rpc.BadRequest",
	fieldViolations: [{ field, description: "Invalid value" }],
});

const google = {
	tokenReply: null as Reply | null,
	sendReplies: {} as Record<string, Reply>,
	tokenRequests: [] as { contentType: string; form: URLSearchParams }[],
	sendRequests: [] as {
		path: string;
		authorization: string;
		contentType: string;
		body: { message: { fid: string } };
	}[],
};

const respond = (response: ServerResponse, reply: Reply) => {
	if (reply === "hang") return;
	if (reply === "reset") return response.destroy();
	response.writeHead(reply.status, { "content-type": "application/json" });
	response.end(reply.body);
};

const server = createServer((request, response) => {
	let raw = "";
	request.setEncoding("utf8");
	request.on("data", (chunk: string) => {
		raw += chunk;
	});
	request.on("end", () => {
		if (request.method === "POST" && request.url === "/token") {
			google.tokenRequests.push({
				contentType: request.headers["content-type"] ?? "",
				form: new URLSearchParams(raw),
			});
			return respond(
				response,
				google.tokenReply ?? {
					status: 200,
					body: JSON.stringify({
						access_token: `ya29.test-${google.tokenRequests.length}`,
						expires_in: 3600,
						token_type: "Bearer",
					}),
				},
			);
		}
		const body = JSON.parse(raw) as { message: { fid: string } };
		google.sendRequests.push({
			path: `${request.method} ${request.url}`,
			authorization: request.headers.authorization ?? "",
			contentType: request.headers["content-type"] ?? "",
			body,
		});
		respond(
			response,
			google.sendReplies[body.message.fid] ?? {
				status: 200,
				body: JSON.stringify({ name: "projects/cap-test/messages/0:1" }),
			},
		);
	});
});

let transport: FcmTransport;
let closedPort: string;

beforeAll(async () => {
	const unused = createServer();
	await new Promise<void>((resolve) => unused.listen(0, "127.0.0.1", resolve));
	closedPort = `http://127.0.0.1:${(unused.address() as AddressInfo).port}`;
	await new Promise((resolve) => unused.close(resolve));

	await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
	const origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
	transport = { tokenUrl: `${origin}/token`, apiUrl: origin, timeoutMs: 5000 };
});

afterAll(async () => {
	server.closeAllConnections();
	await new Promise((resolve) => server.close(resolve));
});

beforeEach(() => {
	resetAccessTokenCache();
	mocks.env = {};
	google.tokenReply = null;
	google.sendReplies = {};
	google.tokenRequests = [];
	google.sendRequests = [];
});

const decode = (part: string | undefined) =>
	JSON.parse(Buffer.from(part ?? "", "base64url").toString());

const verifies = (assertion: string) => {
	const [header, claims, signature] = assertion.split(".");
	return verify(
		"RSA-SHA256",
		Buffer.from(`${header}.${claims}`),
		publicKey,
		Buffer.from(signature ?? "", "base64url"),
	);
};

describe("FCM configuration", () => {
	it("is off until the project, client email and key are all set", () => {
		expect(fcmConfig()).toBeNull();
		mocks.env = {
			FCM_PROJECT_ID: "cap-test",
			FCM_CLIENT_EMAIL: "push@cap-test.iam.gserviceaccount.com",
		};
		expect(fcmConfig()).toBeNull();
		mocks.env.FCM_PRIVATE_KEY = "-----BEGIN PRIVATE KEY-----\\nabc\\n-----END";
		expect(fcmConfig()).toEqual({
			projectId: "cap-test",
			clientEmail: "push@cap-test.iam.gserviceaccount.com",
			privateKey: "-----BEGIN PRIVATE KEY-----\nabc\n-----END",
		});
	});
});

describe("FCM access token", () => {
	it("signs an RS256 service account JWT Google can verify", () => {
		const assertion = serviceAccountAssertion(config, 1_700_000_000_000);
		const [header, claims] = assertion.split(".");
		expect(decode(header)).toEqual({ alg: "RS256", typ: "JWT" });
		expect(decode(claims)).toEqual({
			iss: "push@cap-test.iam.gserviceaccount.com",
			scope: "https://www.googleapis.com/auth/firebase.messaging",
			aud: "https://oauth2.googleapis.com/token",
			iat: 1_700_000_000,
			exp: 1_700_003_600,
		});
		expect(FCM_SCOPE).toBe(decode(claims).scope);
		expect(GOOGLE_TOKEN_URL).toBe(decode(claims).aud);
		expect(verifies(assertion)).toBe(true);
	});

	it("exchanges the signed JWT for an access token", async () => {
		expect(await accessToken(config, transport, 1_700_000_000_000)).toBe(
			"ya29.test-1",
		);
		expect(google.tokenRequests).toHaveLength(1);
		const [request] = google.tokenRequests;
		expect(request?.contentType).toContain("application/x-www-form-urlencoded");
		expect(request?.form.get("grant_type")).toBe(
			"urn:ietf:params:oauth:grant-type:jwt-bearer",
		);
		const assertion = request?.form.get("assertion") ?? "";
		expect(assertion).toBe(serviceAccountAssertion(config, 1_700_000_000_000));
		expect(verifies(assertion)).toBe(true);
	});

	it("reuses the access token until 5 minutes before it expires, then asks again", async () => {
		const start = 1_700_000_000_000;
		const first = await accessToken(config, transport, start);
		expect(await accessToken(config, transport, start + 54 * 60 * 1000)).toBe(
			first,
		);
		expect(google.tokenRequests).toHaveLength(1);
		const second = await accessToken(config, transport, start + 56 * 60 * 1000);
		expect(second).toBe("ya29.test-2");
		expect(google.tokenRequests).toHaveLength(2);
		expect(
			await accessToken(config, transport, start + (56 + 54) * 60 * 1000),
		).toBe(second);
		expect(google.tokenRequests).toHaveLength(2);
	});

	it("asks Google once for callers that arrive together", async () => {
		const tokens = await Promise.all([
			accessToken(config, transport),
			accessToken(config, transport),
			accessToken(config, transport),
		]);
		expect(tokens).toEqual(["ya29.test-1", "ya29.test-1", "ya29.test-1"]);
		expect(google.tokenRequests).toHaveLength(1);
	});

	it("asks again after a refused request instead of keeping its failure", async () => {
		google.tokenReply = { status: 500, body: "{}" };
		const refused = await Promise.allSettled([
			accessToken(config, transport),
			accessToken(config, transport),
		]);
		expect(refused.map((result) => result.status)).toEqual([
			"rejected",
			"rejected",
		]);
		expect(google.tokenRequests).toHaveLength(1);
		google.tokenReply = null;
		expect(await accessToken(config, transport)).toBe("ya29.test-2");
		expect(google.tokenRequests).toHaveLength(2);
	});
});

describe("sendFcmPushes", () => {
	it("sends a notification with the Cap's id to the project's send endpoint", async () => {
		const results = await sendFcmPushes(
			config,
			["fid-one", "fid-two"],
			message,
			transport,
		);
		expect([...results]).toEqual([
			["fid-one", "sent"],
			["fid-two", "sent"],
		]);
		expect(google.tokenRequests).toHaveLength(1);
		expect(google.sendRequests).toHaveLength(2);
		const request = google.sendRequests.find(
			(sent) => sent.body.message.fid === "fid-one",
		);
		expect(request?.path).toBe("POST /v1/projects/cap-test/messages:send");
		expect(request?.authorization).toBe("Bearer ya29.test-1");
		expect(request?.contentType).toBe("application/json");
		expect(request?.body).toEqual({
			message: {
				fid: "fid-one",
				notification: { title: "Launch demo", body: "Alex commented: Nice" },
				data: { capId: "cap123" },
			},
		});
		expect(request?.body).toEqual(JSON.parse(fcmPayload("fid-one", message)));
	});

	it("marks only installation IDs Firebase names as gone or malformed invalid", async () => {
		google.sendReplies = {
			gone: fcmError(404, "NOT_FOUND", "UNREGISTERED"),
			badField: fcmError(400, "INVALID_ARGUMENT", "INVALID_ARGUMENT", {
				message: "Request contains an invalid argument.",
				details: [badRequest("message.fid")],
			}),
			otherField: fcmError(400, "INVALID_ARGUMENT", "INVALID_ARGUMENT", {
				message: "Request contains an invalid argument.",
				details: [badRequest("message.token")],
			}),
			tokenWording: fcmError(400, "INVALID_ARGUMENT", "INVALID_ARGUMENT", {
				message: "The registration token is not a valid FCM registration token",
			}),
			payload: fcmError(400, "INVALID_ARGUMENT", undefined, {
				message: "Invalid value at 'message.data[0].value' (TYPE_STRING), 12",
				details: [badRequest("message.data[0].value")],
			}),
			ambiguous: fcmError(400, "INVALID_ARGUMENT", "INVALID_ARGUMENT", {
				message: "Request contains an invalid argument.",
			}),
			unspecified: fcmError(400, "UNKNOWN", "UNSPECIFIED_ERROR"),
			mismatch: fcmError(403, "PERMISSION_DENIED", "SENDER_ID_MISMATCH"),
			denied: fcmError(
				403,
				"PERMISSION_DENIED",
				"THIRD_PARTY_PERMISSION_DENIED",
			),
			thirdParty: fcmError(401, "UNAUTHENTICATED", "THIRD_PARTY_AUTH_ERROR"),
			quota: fcmError(429, "RESOURCE_EXHAUSTED", "QUOTA_EXCEEDED"),
			internal: fcmError(500, "INTERNAL", "INTERNAL"),
			busy: fcmError(503, "UNAVAILABLE", "UNAVAILABLE"),
			noProject: fcmError(404, "NOT_FOUND"),
			gateway: { status: 502, body: "<html>Bad Gateway</html>" },
			reset: "reset",
		};
		vi.spyOn(console, "error").mockImplementation(() => {});
		const results = await sendFcmPushes(
			config,
			Object.keys(google.sendReplies),
			message,
			transport,
		);
		expect(Object.fromEntries(results)).toEqual({
			gone: "invalid-token",
			badField: "invalid-token",
			otherField: "failed",
			tokenWording: "failed",
			payload: "failed",
			ambiguous: "failed",
			unspecified: "failed",
			mismatch: "failed",
			denied: "failed",
			thirdParty: "failed",
			quota: "failed",
			internal: "failed",
			busy: "failed",
			noProject: "failed",
			gateway: "failed",
			reset: "failed",
		});
	});

	it("fails a send that outlasts the timeout without throwing", async () => {
		google.sendReplies = { slow: "hang" };
		const results = await sendFcmPushes(config, ["slow"], message, {
			...transport,
			timeoutMs: 50,
		});
		expect(Object.fromEntries(results)).toEqual({ slow: "failed" });
		expect(google.sendRequests).toHaveLength(1);
	});

	it("fails every send without throwing when no access token can be had", async () => {
		vi.spyOn(console, "error").mockImplementation(() => {});
		const failed = { "fid-one": "failed", "fid-two": "failed" };
		const installationIds = Object.keys(failed);

		google.tokenReply = {
			status: 400,
			body: JSON.stringify({
				error: "invalid_grant",
				error_description: "Invalid JWT Signature.",
			}),
		};
		expect(
			Object.fromEntries(
				await sendFcmPushes(config, installationIds, message, transport),
			),
		).toEqual(failed);

		google.tokenReply = { status: 200, body: JSON.stringify({}) };
		expect(
			Object.fromEntries(
				await sendFcmPushes(config, installationIds, message, transport),
			),
		).toEqual(failed);

		google.tokenReply = "hang";
		expect(
			Object.fromEntries(
				await sendFcmPushes(config, installationIds, message, {
					...transport,
					timeoutMs: 50,
				}),
			),
		).toEqual(failed);

		expect(
			Object.fromEntries(
				await sendFcmPushes(config, installationIds, message, {
					...transport,
					tokenUrl: `${closedPort}/token`,
				}),
			),
		).toEqual(failed);

		expect(
			Object.fromEntries(
				await sendFcmPushes(
					{ ...config, privateKey: "not a key" },
					installationIds,
					message,
					transport,
				),
			),
		).toEqual(failed);

		expect(google.tokenRequests).toHaveLength(3);
		expect(google.sendRequests).toHaveLength(0);
	});

	it("fails without throwing when the send endpoint is unreachable", async () => {
		const results = await sendFcmPushes(config, ["fid-one"], message, {
			...transport,
			apiUrl: closedPort,
		});
		expect(Object.fromEntries(results)).toEqual({ "fid-one": "failed" });
	});

	it("asks Google for nothing when there is nobody to send to", async () => {
		expect(await sendFcmPushes(config, [], message, transport)).toEqual(
			new Map(),
		);
		expect(google.tokenRequests).toHaveLength(0);
	});
});
