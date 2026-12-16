import { AsyncLocalStorage } from "node:async_hooks";
import type { SQL } from "drizzle-orm";
import { MySqlDialect } from "drizzle-orm/mysql-core";
import { Effect, Layer, Option } from "effect";
import type { NextAuthOptions } from "next-auth";
import { encode } from "next-auth/jwt";
import { beforeEach, describe, expect, it, vi } from "vitest";

const SECRET = "next-auth-secret";

type Row = {
	id: string;
	email: string;
	authSessionVersion: number;
	activeOrganizationId: string;
};

const mocks = vi.hoisted(() => ({
	rows: new Map<string, Row>(),
	reads: [] as string[],
	beforeRead: null as null | ((id: string) => Promise<void>),
}));

// Stands in for the request a session cookie arrives on.
const requestCookie = new AsyncLocalStorage<string>();

// Stands in for one server render: React's cache keeps one result per cached
// function for the render it runs in, and none outside a render.
const render = await vi.hoisted(async () => {
	const { AsyncLocalStorage } = await import("node:async_hooks");
	return new AsyncLocalStorage<Map<unknown, unknown>>();
});

vi.mock("react", async (importOriginal) => ({
	...(await importOriginal<typeof import("react")>()),
	cache:
		<T>(fn: () => T) =>
		() => {
			const results = render.getStore();
			if (!results) return fn();
			if (!results.has(fn)) results.set(fn, fn());
			return results.get(fn) as T;
		},
}));

vi.mock("server-only", () => ({}));

vi.mock("@cap/env", () => ({
	serverEnv: () => ({ NEXTAUTH_SECRET: SECRET }),
	buildEnv: { NEXT_PUBLIC_IS_CAP: undefined },
}));

vi.mock("@cap/database", () => {
	const dialect = new MySqlDialect();
	const read = (where: SQL) => {
		const id = String(dialect.sqlToQuery(where).params[0]);
		return {
			limit: async () => {
				mocks.reads.push(id);
				await mocks.beforeRead?.(id);
				const row = mocks.rows.get(id);
				return row ? [row] : [];
			},
			// biome-ignore lint/suspicious/noThenProperty: drizzle query builders are thenable
			then: (resolve: (rows: Row[]) => void) => {
				mocks.reads.push(id);
				const row = mocks.rows.get(id);
				resolve(row ? [row] : []);
			},
		};
	};
	return { db: () => ({ select: () => ({ from: () => ({ where: read }) }) }) };
});

vi.mock("@cap/database/auth/sso", () => ({
	validateSsoSignIn: vi.fn(),
	provisionSsoMembership: vi.fn(),
}));

vi.mock("../../../../packages/database/auth/drizzle-adapter", () => ({
	DrizzleAdapter: () => ({}),
}));

vi.mock("../../../../packages/database/auth/disposable-signup", () => ({
	isDisposableEmailSignup: async () => false,
}));

// next-auth reads the cookie from the current request and decodes it once.
vi.mock("next-auth", async (importOriginal) => ({
	...(await importOriginal<typeof import("next-auth")>()),
	getServerSession: async (options: NextAuthOptions) => {
		const cookie = requestCookie.getStore();
		if (!cookie || !options.jwt?.decode) return null;
		const token = await options.jwt.decode({ token: cookie, secret: SECRET });
		if (!token) return null;
		return { user: { id: token.id }, expires: "" };
	},
}));

const { getServerSessionWithUser } = await import(
	"@cap/database/auth/auth-options"
);
const { getCurrentUser, getSession } = await import(
	"@cap/database/auth/session"
);
const { db } = await import("@cap/database");
const { Database, getCurrentUser: getEffectUser } = await import(
	"@cap/web-backend"
);
const { DatabaseError } = await import("@cap/web-domain");

const database = Layer.succeed(
	Database,
	Database.make({
		use: (callback) =>
			Effect.tryPromise({
				try: () => callback(db() as never),
				catch: (cause) => new DatabaseError({ cause }),
			}),
	}),
);

const inRender = <T>(cookie: string, run: () => Promise<T>) =>
	render.run(new Map(), () => requestCookie.run(cookie, run));

const cookieFor = (id: string, sessionVersion: number) =>
	encode({
		token: { id, email: `${id}@example.com`, sessionVersion },
		secret: SECRET,
	});

const row = (id: string, authSessionVersion = 0): Row => ({
	id,
	email: `${id}@example.com`,
	authSessionVersion,
	activeOrganizationId: `${id}-org`,
});

beforeEach(() => {
	mocks.rows.clear();
	mocks.reads = [];
	mocks.beforeRead = null;
});

describe("getServerSessionWithUser", () => {
	it("returns the session with the full user row from one read", async () => {
		mocks.rows.set("alex", row("alex"));
		const cookie = await cookieFor("alex", 0);

		const result = await requestCookie.run(cookie, getServerSessionWithUser);

		expect(result.session?.user).toMatchObject({ id: "alex" });
		expect(result.user).toEqual(row("alex"));
		expect(mocks.reads).toEqual(["alex"]);
	});

	it("returns no session or user for a signed-out session version", async () => {
		mocks.rows.set("alex", row("alex", 1));
		const cookie = await cookieFor("alex", 0);

		const result = await requestCookie.run(cookie, getServerSessionWithUser);

		expect(result).toEqual({ session: null, user: null });
	});

	it("returns nothing without a session cookie", async () => {
		const result = await getServerSessionWithUser();

		expect(result).toEqual({ session: null, user: null });
		expect(mocks.reads).toEqual([]);
	});

	it("keeps each call's user to that call when requests overlap", async () => {
		mocks.rows.set("alex", row("alex"));
		mocks.rows.set("sam", row("sam"));
		let releaseAlex = () => {};
		const alexWaits = new Promise<void>((resolve) => {
			releaseAlex = resolve;
		});
		mocks.beforeRead = async (id) => {
			if (id === "alex") await alexWaits;
		};

		const alex = requestCookie.run(
			await cookieFor("alex", 0),
			getServerSessionWithUser,
		);
		const sam = await requestCookie.run(
			await cookieFor("sam", 0),
			getServerSessionWithUser,
		);
		releaseAlex();

		expect(sam.user?.id).toBe("sam");
		expect((await alex).user?.id).toBe("alex");
	});
});

describe("getCurrentUser", () => {
	it("returns the row read by the session check without reading again", async () => {
		mocks.rows.set("alex", row("alex"));
		const cookie = await cookieFor("alex", 0);

		const user = await requestCookie.run(cookie, getCurrentUser);

		expect(user).toEqual(row("alex"));
		expect(mocks.reads).toEqual(["alex"]);
	});

	it("returns null for a stale session", async () => {
		mocks.rows.set("alex", row("alex", 2));
		const cookie = await cookieFor("alex", 1);

		expect(await requestCookie.run(cookie, getCurrentUser)).toBeNull();
	});
});

describe("one server render", () => {
	const everyAuthCaller = async () => {
		const session = await getSession();
		const user = await getCurrentUser();
		const effectUser = await Effect.runPromise(
			getEffectUser.pipe(Effect.provide(database)),
		);
		return {
			sessionUserId: (session?.user as { id: string } | undefined)?.id,
			userId: user?.id,
			effectUserId: Option.getOrNull(effectUser)?.id,
		};
	};

	it("checks the session and reads the user once for every caller", async () => {
		mocks.rows.set("alex", row("alex"));

		const seen = await inRender(await cookieFor("alex", 0), everyAuthCaller);

		expect(seen).toEqual({
			sessionUserId: "alex",
			userId: "alex",
			effectUserId: "alex",
		});
		expect(mocks.reads).toEqual(["alex"]);
	});

	it("gives each render its own session and user", async () => {
		mocks.rows.set("alex", row("alex"));
		mocks.rows.set("sam", row("sam"));

		const [alex, sam] = await Promise.all([
			inRender(await cookieFor("alex", 0), everyAuthCaller),
			inRender(await cookieFor("sam", 0), everyAuthCaller),
		]);

		expect(alex.effectUserId).toBe("alex");
		expect(alex.userId).toBe("alex");
		expect(sam.effectUserId).toBe("sam");
		expect(sam.userId).toBe("sam");
		expect(mocks.reads.sort()).toEqual(["alex", "sam"]);
	});

	it("checks the session again outside a render", async () => {
		mocks.rows.set("alex", row("alex"));

		await requestCookie.run(await cookieFor("alex", 0), everyAuthCaller);

		expect(mocks.reads).toEqual(["alex", "alex", "alex"]);
	});
});
