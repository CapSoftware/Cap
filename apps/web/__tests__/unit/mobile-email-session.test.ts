import type { AuthHooks } from "@cap/database/auth/auth-options";
import type { DbClient } from "@cap/web-backend/src/Database";
import type { HttpApi } from "@effect/platform";
import type { SQL } from "drizzle-orm";
import { MySqlDialect } from "drizzle-orm/mysql-core";
import type { Context, Layer as EffectLayer } from "effect";
import {
	afterAll,
	afterEach,
	beforeAll,
	beforeEach,
	describe,
	expect,
	it,
	vi,
} from "vitest";
import { resetRangeListCache } from "@/lib/ip-reputation";
import {
	DATACENTER_ADDRESS,
	listFetch,
	UNLISTED_ADDRESS,
} from "../fixtures/ip-reputation-lists";

type TokenRow = { identifier: string; token: string; expires: Date };

const mocks = vi.hoisted(() => ({
	isRateLimited: vi.fn<(ruleId: string, opts?: unknown) => Promise<boolean>>(),
	sendEmail: vi.fn<(input: { react: { code: string } }) => Promise<void>>(),
	emailStatus: { configured: true } as
		| { configured: true }
		| { configured: false; reason: string },
	isCap: undefined as string | undefined,
	tokenRow: null as TokenRow | null,
	selectBarrier: null as null | { size: number; waiting: (() => void)[] },
	apiKeys: [] as string[],
	getUserByEmail: vi.fn(async (email: string) => ({
		id: "user-1",
		email,
	})),
	dispose: async () => {},
	disposableSignup: vi.fn<(email: string) => Promise<boolean>>(),
	blockedDomains: undefined as string | undefined,
	derivedSecrets: false,
	ipReputationLog: "off" as string | undefined,
	afterTasks: [] as (() => Promise<unknown>)[],
}));

vi.mock("next/server", async (importOriginal) => ({
	...(await importOriginal<typeof import("next/server")>()),
	after: (task: () => Promise<unknown>) => {
		mocks.afterTasks.push(task);
	},
}));

vi.mock("server-only", () => ({}));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));
vi.mock("@/lib/rate-limit", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/lib/rate-limit")>()),
	isRateLimited: mocks.isRateLimited,
}));
vi.mock("@cap/database/emails/config", () => ({
	sendEmail: mocks.sendEmail,
	getEmailDeliveryStatus: () => mocks.emailStatus,
}));
vi.mock("@cap/env", async (importOriginal) => {
	const original = await importOriginal<typeof import("@cap/env")>();
	return {
		...original,
		serverEnv: () => ({
			...original.serverEnv(),
			CAP_BLOCKED_SIGNUP_DOMAINS: mocks.blockedDomains,
			CAP_IP_REPUTATION_LOG: mocks.ipReputationLog,
			CAP_DERIVED_SERVER_SECRETS: mocks.derivedSecrets,
		}),
		buildEnv: {
			...original.buildEnv,
			get NEXT_PUBLIC_IS_CAP() {
				return mocks.isCap;
			},
		},
	};
});
vi.mock("@cap/database/auth/disposable-signup", () => ({
	isDisposableEmailSignup: mocks.disposableSignup,
}));
vi.mock("@cap/database/emails/otp-email", () => ({
	OTPEmail: (props: { code: string; email: string }) => props,
}));
vi.mock("@/lib/account-deletion-request", () => ({
	createAccountDeletionRequest: vi.fn(),
	createMobileContentReport: vi.fn(),
	hasPendingAccountDeletion: vi.fn(async () => false),
}));
vi.mock("@cap/database/auth/auth-options", () => ({
	authOptions: (_sso: unknown, hooks?: AuthHooks) => ({
		adapter: {
			createUser: vi.fn(async ({ email }: { email: string }) => {
				hooks?.onUserCreated?.();
				return { id: "user-1", email };
			}),
			getUserByEmail: mocks.getUserByEmail,
			updateUser: vi.fn(async ({ id }: { id: string }) => ({ id })),
		},
	}),
}));

vi.mock("@/lib/server", async () => {
	const { Database, Videos } = await import("@cap/web-backend");
	const { HttpAuthMiddleware } = await import("@cap/web-domain");
	const { HttpApiBuilder, HttpServer } = await import("@effect/platform");
	const { Effect, Layer } = await import("effect");
	const Db = await import("@cap/database/schema");

	const matches = (condition: SQL, row: TokenRow) => {
		const query = new MySqlDialect().sqlToQuery(condition);
		const columns = [
			...query.sql.matchAll(
				/`verification_tokens`\.`(identifier|token)`\s*=\s*\?/g,
			),
		].map((match) => match[1] as "identifier" | "token");
		if (columns.length === 0) {
			throw new Error(`Unexpected predicate: ${query.sql}`);
		}
		return columns.every((column, i) => row[column] === query.params[i]);
	};

	const waitAtBarrier = async () => {
		const barrier = mocks.selectBarrier;
		if (!barrier) return;
		await new Promise<void>((resolve) => {
			barrier.waiting.push(resolve);
			if (barrier.waiting.length >= barrier.size) {
				for (const release of barrier.waiting) release();
			}
		});
	};

	const client = {
		select: () => ({
			from: (table: unknown) => ({
				where: (condition: SQL) => ({
					limit: async () => {
						if (table !== Db.verificationTokens) return [];
						const row = mocks.tokenRow;
						const result = row && matches(condition, row) ? [{ ...row }] : [];
						await waitAtBarrier();
						return result;
					},
				}),
			}),
		}),
		insert: (table: unknown) => ({
			values: async (value: TokenRow & { id?: string }) => {
				if (table === Db.verificationTokens) {
					mocks.tokenRow = {
						identifier: value.identifier,
						token: value.token,
						expires: value.expires,
					};
				}
				if (table === Db.authApiKeys && value.id) mocks.apiKeys.push(value.id);
			},
		}),
		update: (table: unknown) => ({
			set: (value: Partial<TokenRow>) => ({
				where: async (condition: SQL) => {
					const row = mocks.tokenRow;
					if (
						table === Db.verificationTokens &&
						row &&
						matches(condition, row)
					) {
						mocks.tokenRow = { ...row, ...value };
					}
				},
			}),
		}),
		delete: (table: unknown) => ({
			where: async (condition: SQL) => {
				await Promise.resolve();
				if (table !== Db.verificationTokens) return [{ affectedRows: 0 }];
				const row = mocks.tokenRow;
				if (row && matches(condition, row)) {
					mocks.tokenRow = null;
					return [{ affectedRows: 1 }];
				}
				return [{ affectedRows: 0 }];
			},
		}),
	};
	const clientWithTransaction = {
		...client,
		transaction: async (callback: (tx: typeof client) => Promise<unknown>) =>
			callback(client),
	};

	const database = Layer.succeed(
		Database,
		Database.make({
			use: (callback) =>
				Effect.promise(() =>
					callback(clientWithTransaction as unknown as DbClient),
				),
		}),
	);
	const videos = Layer.succeed(
		Videos,
		{} as unknown as Context.Tag.Service<typeof Videos>,
	);
	const auth = Layer.succeed(HttpAuthMiddleware, Effect.die("unused"));

	return {
		apiToHandler: (
			api: EffectLayer.Layer<
				HttpApi.Api,
				never,
				| Context.Tag.Identifier<typeof Database>
				| Context.Tag.Identifier<typeof Videos>
				| Context.Tag.Identifier<typeof HttpAuthMiddleware>
			>,
		) => {
			const handler = api.pipe(
				Layer.provideMerge(auth),
				Layer.provideMerge(database),
				Layer.provideMerge(videos),
				Layer.merge(HttpServer.layerContext),
				HttpApiBuilder.toWebHandler,
			);
			mocks.dispose = handler.dispose;
			return handler.handler;
		},
	};
});

describe("mobile email sessions", () => {
	let POST: typeof import("@/app/api/mobile/[...route]/route").POST;

	beforeAll(async () => {
		Object.assign(process.env, {
			NEXT_PUBLIC_WEB_URL: "http://localhost",
			WEB_URL: "http://localhost",
			DATABASE_URL: "mysql://unused:unused@127.0.0.1:3306/unused",
			NEXTAUTH_SECRET: "synthetic-test-secret-that-is-long-enough",
			NEXTAUTH_URL: "http://localhost",
			CAP_AWS_BUCKET: "synthetic",
			CAP_AWS_REGION: "us-east-1",
			CAP_AWS_ACCESS_KEY: "synthetic",
			CAP_AWS_SECRET_KEY: "synthetic",
			RESEND_API_KEY: "synthetic",
			NODE_ENV: "test",
		});
		({ POST } = await import("@/app/api/mobile/[...route]/route"));
	});

	beforeEach(() => {
		mocks.isRateLimited.mockReset().mockResolvedValue(false);
		mocks.sendEmail.mockReset().mockResolvedValue(undefined);
		mocks.emailStatus = { configured: true };
		mocks.isCap = undefined;
		mocks.tokenRow = null;
		mocks.selectBarrier = null;
		mocks.apiKeys = [];
		mocks.disposableSignup.mockReset();
		mocks.disposableSignup.mockResolvedValue(false);
		mocks.blockedDomains = undefined;
		mocks.derivedSecrets = false;
		mocks.ipReputationLog = "off";
		mocks.afterTasks = [];
		mocks.getUserByEmail.mockImplementation(async (email: string) => ({
			id: "user-1",
			email,
		}));
	});

	afterAll(() => mocks.dispose());
	afterEach(() => vi.unstubAllEnvs());

	const post = (path: string, body: unknown, address?: string) =>
		POST(
			new Request(`http://localhost/api/mobile/session/email/${path}`, {
				method: "POST",
				headers: {
					"Content-Type": "application/json",
					...(address ? { "x-real-ip": address } : {}),
				},
				body: JSON.stringify(body),
			}),
		);

	const requestCode = async (email = "person@example.com") => {
		const response = await post("request", { email });
		expect(response.status).toBe(200);
		const code = mocks.sendEmail.mock.calls.at(-1)?.[0].react.code;
		if (!code) throw new Error("No code was sent");
		return code;
	};

	const wrongCode = (code: string) => (code === "123456" ? "654321" : "123456");

	it.each([undefined, "", "false"])(
		"logs a usable self-host code with NEXT_PUBLIC_IS_CAP=%j and email disabled",
		async (isCap) => {
			mocks.isCap = isCap;
			mocks.emailStatus = {
				configured: false,
				reason: "Email is not configured",
			};
			vi.stubEnv("NODE_ENV", "production");
			const log = vi.spyOn(console, "log").mockImplementation(() => {});
			const response = await post("request", { email: "person@example.com" });
			expect(response.status).toBe(200);
			expect(mocks.sendEmail).not.toHaveBeenCalled();
			const codeLine = log.mock.calls.find(([line]) =>
				/^Code: \d{6}$/.test(line),
			);
			expect(codeLine).toBeDefined();
			const code = String(codeLine?.[0]).slice("Code: ".length);
			expect(
				(await post("verify", { email: "person@example.com", code })).status,
			).toBe(200);
		},
	);

	it("fails on Cap Cloud without printing a code when email is disabled", async () => {
		mocks.emailStatus = {
			configured: false,
			reason: "Email is not configured",
		};
		mocks.isCap = "true";
		vi.stubEnv("NODE_ENV", "production");
		const log = vi.spyOn(console, "log").mockImplementation(() => {});
		const response = await post("request", { email: "person@example.com" });
		expect(response.status).toBe(500);
		expect(mocks.sendEmail).not.toHaveBeenCalled();
		expect(
			log.mock.calls.some(([line]) => /^Code: \d{6}$/.test(String(line))),
		).toBe(false);
	});

	it("sends a code and signs in with it", async () => {
		const code = await requestCode(" Person@Example.com ");

		const response = await post("verify", {
			email: "person@example.com",
			code,
		});

		expect(response.status).toBe(200);
		expect(await response.json()).toMatchObject({
			type: "api_key",
			userId: "user-1",
		});
		expect(mocks.tokenRow).toBeNull();
		expect(mocks.isRateLimited.mock.calls.map(([ruleId]) => ruleId)).toEqual([
			"rl_auth_otp_send",
			"rl_auth_otp_verify",
		]);
	});

	it.each([
		[false, true],
		[true, false],
	])(
		"signs in with a code sent before derived secrets changed from %j to %j",
		async (before, after) => {
			mocks.derivedSecrets = before;
			const code = await requestCode();
			mocks.derivedSecrets = after;
			const response = await post("verify", {
				email: "person@example.com",
				code,
			});
			expect(response.status).toBe(200);
		},
	);

	it("rejects a wrong code with derived secrets on", async () => {
		mocks.derivedSecrets = true;
		const code = await requestCode();
		const response = await post("verify", {
			email: "person@example.com",
			code: wrongCode(code),
		});
		expect(response.status).toBe(403);
	});

	describe("new accounts from a listed range", () => {
		const newAccountLogs = () =>
			vi
				.mocked(console.warn)
				.mock.calls.filter(
					([message]) =>
						message === "[ip-reputation] New account from a listed range",
				)
				.map(([, details]) => details);

		beforeEach(() => {
			resetRangeListCache();
			mocks.ipReputationLog = "log";
			vi.stubEnv("VERCEL", "1");
			vi.stubGlobal("fetch", vi.fn(listFetch));
			vi.spyOn(console, "warn").mockImplementation(() => {});
		});

		afterEach(() => vi.unstubAllGlobals());

		const verifyFrom = async (address: string) => {
			const code = await requestCode();
			return post("verify", { email: "person@example.com", code }, address);
		};

		it("logs a new account after the response", async () => {
			mocks.getUserByEmail.mockResolvedValue(null as never);

			const response = await verifyFrom(DATACENTER_ADDRESS);

			expect(response.status).toBe(200);
			expect(newAccountLogs()).toEqual([]);
			await Promise.all(mocks.afterTasks.splice(0).map((task) => task()));
			expect(newAccountLogs()).toEqual([
				{
					surface: "mobile-email-session",
					label: "datacenter",
					address: DATACENTER_ADDRESS,
				},
			]);
		});

		it("logs nothing for a new account from another address", async () => {
			mocks.getUserByEmail.mockResolvedValue(null as never);

			expect((await verifyFrom(UNLISTED_ADDRESS)).status).toBe(200);
			await Promise.all(mocks.afterTasks.splice(0).map((task) => task()));
			expect(newAccountLogs()).toEqual([]);
		});

		it("does nothing when an existing account signs in", async () => {
			expect((await verifyFrom(DATACENTER_ADDRESS)).status).toBe(200);
			expect(mocks.afterTasks).toHaveLength(0);
			expect(fetch).not.toHaveBeenCalled();
		});
	});

	it("sends and signs in under the compatibility-normalized email", async () => {
		const code = await requestCode("Person@\uFF25xample.com");
		expect(mocks.sendEmail.mock.calls.at(-1)?.[0]).toMatchObject({
			email: "person@example.com",
		});

		const response = await post("verify", {
			email: "person@example.com",
			code,
		});

		expect(response.status).toBe(200);
		expect(mocks.getUserByEmail).toHaveBeenLastCalledWith("person@example.com");
	});

	it("sends and signs in an accented domain under its punycode form", async () => {
		const code = await requestCode("person@exámple.com");
		expect(mocks.sendEmail.mock.calls.at(-1)?.[0]).toMatchObject({
			email: "person@xn--exmple-qta.com",
		});

		const response = await post("verify", {
			email: "person@exámple.com",
			code,
		});

		expect(response.status).toBe(200);
		expect(mocks.getUserByEmail).toHaveBeenLastCalledWith(
			"person@xn--exmple-qta.com",
		);
	});

	it("refuses a non-ASCII local part without sending a code", async () => {
		const request = await post("request", { email: "pérson@example.com" });
		const verify = await post("verify", {
			email: "pérson@example.com",
			code: "123456",
		});

		expect(request.status).toBe(400);
		expect(verify.status).toBe(400);
		expect(mocks.sendEmail).not.toHaveBeenCalled();
	});

	it("uses one bucket per normalized email", async () => {
		await requestCode(" Person@Example.com ");
		await requestCode("person@example.com");

		const [first, second] = mocks.isRateLimited.mock.calls.map(
			([, opts]) => (opts as { key: string }).key,
		);
		expect(first).toMatch(/^email-code-send:[0-9a-f]{64}$/);
		expect(second).toBe(first);
	});

	it("checks the same network before separate recipients and redacts the keys", async () => {
		vi.stubEnv("VERCEL", "1");
		const ip = "192.0.2.3";
		for (const email of ["first@example.com", "second@example.com"]) {
			expect((await post("request", { email }, ip)).status).toBe(200);
		}

		const keys = mocks.isRateLimited.mock.calls.map(
			([, opts]) => (opts as { key: string }).key,
		);
		expect(keys).toHaveLength(4);
		expect(keys[0]).toMatch(/^email-code-send-network:[0-9a-f]{64}$/);
		expect(keys[0]).toBe(keys[2]);
		expect(keys[1]).not.toBe(keys[3]);
	});

	it("stops at the network limit without sending mail or consuming a valid code", async () => {
		const email = "person@example.com";
		const code = await requestCode(email);
		const token = mocks.tokenRow;
		mocks.isRateLimited.mockClear().mockResolvedValue(true);
		vi.stubEnv("VERCEL", "1");
		const ip = "192.0.2.4";
		expect((await post("request", { email }, ip)).status).toBe(429);
		expect((await post("verify", { email, code }, ip)).status).toBe(429);
		expect(
			mocks.isRateLimited.mock.calls.map(
				([, opts]) => (opts as { key: string }).key,
			),
		).toEqual([
			expect.stringMatching(/^email-code-send-network:/),
			expect.stringMatching(/^email-code-verify-network:/),
		]);
		expect(mocks.sendEmail).toHaveBeenCalledTimes(1);
		expect(mocks.tokenRow).toBe(token);
		expect(mocks.apiKeys).toEqual([]);
	});

	it("records new and repeat mobile sign-ins only after success with a stable, private reference", async () => {
		const log = vi.spyOn(console, "info").mockImplementation(() => {});
		try {
			mocks.isCap = "true";
			const email = "person@example.com";
			mocks.getUserByEmail.mockResolvedValueOnce(null as never);
			for (const created of [true, false]) {
				const code = await requestCode(email);
				expect((await post("verify", { email, code })).status).toBe(200);
				expect(log).toHaveBeenLastCalledWith(
					"[auth] Mobile email sign-in completed",
					{
						created,
						accountRef: expect.stringMatching(/^[0-9a-f]{24}$/),
					},
				);
				expect((await post("verify", { email, code })).status).toBe(403);
			}
			const entries = log.mock.calls.filter(
				([message]) => message === "[auth] Mobile email sign-in completed",
			);
			expect(entries).toHaveLength(2);
			expect(entries[0]?.[1].accountRef).toBe(entries[1]?.[1].accountRef);
		} finally {
			log.mockRestore();
		}
	});

	it("refuses new accounts on disposable addresses without sending a code", async () => {
		mocks.disposableSignup.mockImplementation(
			async (email) => email === "new@throwaway.example",
		);

		const response = await post("request", { email: "New@Throwaway.example" });
		expect(response.status).toBe(403);
		expect(mocks.sendEmail).not.toHaveBeenCalled();
		expect(mocks.tokenRow).toBeNull();

		await requestCode("person@example.com");
	});

	it("checks for disposable addresses only after the rate limit", async () => {
		mocks.isRateLimited.mockResolvedValue(true);

		const response = await post("request", { email: "person@example.com" });
		expect(response.status).toBe(429);
		expect(mocks.disposableSignup).not.toHaveBeenCalled();
	});

	it("refuses blocked domains without sending a code", async () => {
		mocks.blockedDomains = "blocked.example";

		const response = await post("request", {
			email: "someone@blocked.example",
		});
		expect(response.status).toBe(403);
		expect(mocks.sendEmail).not.toHaveBeenCalled();
	});

	it("returns 429 without sending when code requests are limited", async () => {
		mocks.isRateLimited.mockResolvedValue(true);

		const response = await post("request", { email: "person@example.com" });

		expect(response.status).toBe(429);
		expect(mocks.sendEmail).not.toHaveBeenCalled();
		expect(mocks.tokenRow).toBeNull();
	});

	it("returns 429 and keeps the code when verification is limited", async () => {
		const code = await requestCode();
		mocks.isRateLimited.mockResolvedValue(true);

		const response = await post("verify", {
			email: "person@example.com",
			code,
		});

		expect(response.status).toBe(429);
		expect(mocks.tokenRow).not.toBeNull();
		expect(mocks.apiKeys).toEqual([]);
	});

	it("invalidates the code after a wrong attempt", async () => {
		const code = await requestCode();

		const wrong = await post("verify", {
			email: "person@example.com",
			code: wrongCode(code),
		});
		const retry = await post("verify", {
			email: "person@example.com",
			code,
		});

		expect(wrong.status).toBe(403);
		expect(retry.status).toBe(403);
		expect(mocks.apiKeys).toEqual([]);
	});

	it("rejects an expired code", async () => {
		const code = await requestCode();
		if (!mocks.tokenRow) throw new Error("No stored code");
		mocks.tokenRow.expires = new Date(Date.now() - 1000);

		const response = await post("verify", {
			email: "person@example.com",
			code,
		});

		expect(response.status).toBe(403);
		expect(mocks.tokenRow).toBeNull();
	});

	it("lets only one of two concurrent verifications use a code", async () => {
		const code = await requestCode();
		mocks.selectBarrier = { size: 2, waiting: [] };

		const responses = await Promise.all([
			post("verify", { email: "person@example.com", code }),
			post("verify", { email: "person@example.com", code }),
		]);

		expect(responses.map((response) => response.status).sort()).toEqual([
			200, 403,
		]);
		expect(mocks.apiKeys).toHaveLength(1);
	});
});
