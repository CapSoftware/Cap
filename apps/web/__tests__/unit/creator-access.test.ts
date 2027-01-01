import { readdirSync, readFileSync } from "node:fs";
import { join, relative } from "node:path";
import { isCreatorEmail } from "@cap/database/auth/creator-access";
import { getCurrentUser } from "@cap/database/auth/session";
import { HttpAuthMiddleware, RpcAuthMiddleware } from "@cap/web-domain";
import { HttpServerRequest } from "@effect/platform";
import { Effect, Layer } from "effect";
import { Hono } from "hono";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { withAuth, withViewerAuth } from "@/app/api/utils";
import {
	getCurrentUser as effectCurrentUser,
	HttpAuthMiddlewareLive,
	provideOptionalAuth,
} from "../../../../packages/web-backend/src/Auth";
import { Database } from "../../../../packages/web-backend/src/Database";
import { RpcAuthMiddlewareLive } from "../../../../packages/web-backend/src/Rpcs";

const state = vi.hoisted(() => ({
	creators: undefined as string | undefined,
	email: "guest@viewer.example",
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/env", () => ({
	serverEnv: () => ({
		WEB_URL: "https://cap.so",
		CAP_CREATOR_EMAILS: state.creators,
	}),
	buildEnv: { NEXT_PUBLIC_WEB_URL: "https://cap.so" },
}));
vi.mock("@cap/database", () => ({
	db: () => {
		throw new Error("The session already holds the user");
	},
}));
vi.mock("@cap/database/auth/auth-options", () => ({
	getServerSessionWithUser: async () => ({
		session: { user: { id: "user-1" } },
		user: { id: "user-1", email: state.email, activeOrganizationId: "org-1" },
	}),
}));

beforeEach(() => {
	state.creators = undefined;
	state.email = "guest@viewer.example";
});

describe("CAP_CREATOR_EMAILS", () => {
	it.each([undefined, "", "  "])(
		"lets everyone create when it is %j",
		(list) => {
			state.creators = list;
			expect(isCreatorEmail("guest@viewer.example")).toBe(true);
		},
	);

	it.each([
		["creator.example", "a@creator.example", true],
		["creator.example", "A@Creator.Example", true],
		["one@creator.example", "one@creator.example", true],
		["one@creator.example", "two@creator.example", false],
		["creator.example", "a@guest.creator.example", false],
		["creator.example", "a@notcreator.example", false],
		["creator.example", "a@creator.example.evil.example", false],
		["creator.example", "creator.example@evil.example", false],
		["creator.example", null, false],
		[",", "a@creator.example", false],
		["*", "a@creator.example", false],
	])("with %j answers for %j", (list, email, allowed) => {
		state.creators = list;
		expect(isCreatorEmail(email)).toBe(allowed);
	});
});

const database = Layer.succeed(Database, {
	use: () => Effect.die("The session already holds the user"),
} as never);
const httpRequest = Layer.succeed(
	HttpServerRequest.HttpServerRequest,
	HttpServerRequest.fromWeb(new Request("https://cap.so/api")),
);

const succeeds = <A, E>(effect: Effect.Effect<A, E>) =>
	Effect.runPromise(
		Effect.match(effect, { onFailure: () => false, onSuccess: () => true }),
	);

const honoStatus = async (middleware: typeof withAuth) =>
	(
		await new Hono()
			.use(middleware)
			.get("/api/me", (c) => c.text("ok"))
			.request("https://cap.so/api/me")
	).status;

// Each entry is one way the server learns who sent a request with a session
// cookie. Every path that creates content goes through one of them.
const sessionDoors = async () => ({
	serverActions: (await getCurrentUser()) !== null,
	honoRoutes: (await honoStatus(withAuth)) === 200,
	effectRoutes: await succeeds(
		Effect.flatMap(HttpAuthMiddleware, (middleware) => middleware).pipe(
			Effect.provide(HttpAuthMiddlewareLive),
			Effect.provide(Layer.merge(database, httpRequest)),
			Effect.scoped,
		) as Effect.Effect<unknown, unknown>,
	),
	rpc: await succeeds(
		Effect.flatMap(RpcAuthMiddleware, (middleware) =>
			middleware({} as never),
		).pipe(
			Effect.provide(RpcAuthMiddlewareLive),
			Effect.provide(database),
		) as Effect.Effect<unknown, unknown>,
	),
	mobileSession: await Effect.runPromise(
		effectCurrentUser.pipe(
			Effect.map((user) => user._tag === "Some"),
			Effect.provide(database),
		) as Effect.Effect<boolean>,
	),
});

const viewerDoors = async () => ({
	comment: (await getCurrentUser("viewer"))?.id,
	commentMedia: await honoStatus(withViewerAuth),
	watch: await Effect.runPromise(
		provideOptionalAuth(
			Effect.serviceOption((await import("@cap/web-domain")).CurrentUser).pipe(
				Effect.map((user) => user._tag),
			),
		).pipe(Effect.provide(database)) as Effect.Effect<string>,
	),
});

const open = {
	serverActions: true,
	honoRoutes: true,
	effectRoutes: true,
	rpc: true,
	mobileSession: true,
};

describe("a signed-in browser", () => {
	it("creates content when no list is set", async () => {
		expect(await sessionDoors()).toEqual(open);
	});

	it("creates content when the account is listed", async () => {
		state.creators = "viewer.example";
		expect(await sessionDoors()).toEqual(open);
	});

	it("only watches and comments when the account is not listed", async () => {
		state.creators = "creator.example";
		expect(await sessionDoors()).toEqual({
			serverActions: false,
			honoRoutes: false,
			effectRoutes: false,
			rpc: false,
			mobileSession: false,
		});
		expect(await viewerDoors()).toEqual({
			comment: "user-1",
			commentMedia: 200,
			watch: "Some",
		});
	});
});

const sources = (directory: string): string[] =>
	readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
		if (["node_modules", "__tests__", ".next", "dist"].includes(entry.name))
			return [];
		const path = join(directory, entry.name);
		if (entry.isDirectory()) return sources(path);
		return /\.tsx?$/.test(entry.name) ? [path] : [];
	});

describe("code that accepts an account that may only watch and comment", () => {
	const root = join(process.cwd(), "../..");
	const files = [process.cwd(), join(root, "packages")].flatMap(sources);
	const matching = (pattern: RegExp) =>
		files
			.filter((file) => pattern.test(readFileSync(file, "utf8")))
			.map((file) => relative(root, file))
			.sort();

	it("is limited to the share page, the player and comments", () => {
		expect(matching(/getCurrentUser\("viewer"\)|withViewerAuth/)).toEqual([
			"apps/web/actions/videos/delete-comment.ts",
			"apps/web/actions/videos/download.ts",
			"apps/web/actions/videos/get-transcript.ts",
			"apps/web/actions/videos/new-comment.ts",
			"apps/web/actions/videos/new-media-comment.ts",
			"apps/web/app/(org)/login/page.tsx",
			"apps/web/app/(org)/signup/page.tsx",
			"apps/web/app/Layout/current-user.ts",
			"apps/web/app/api/upload/[...route]/comment-media.ts",
			"apps/web/app/api/utils.ts",
			"apps/web/app/api/video/comment/delete/route.ts",
			"apps/web/app/embed/[videoId]/page.tsx",
			"apps/web/app/utils/auth.ts",
		]);
		expect(matching(/app\/utils\/auth"/)).toEqual([
			"apps/web/app/s/[videoId]/page.tsx",
		]);
	});

	it("does not read the session without the creator check", () => {
		expect(
			matching(/\bget(?:ServerSession|ServerSessionWithUser|SessionUser)\(/),
		).toEqual([
			"packages/database/auth/auth-options.ts",
			"packages/database/auth/session.ts",
			"packages/web-backend/src/Auth.ts",
		]);
	});

	it("does not accept an API key without the creator check", () => {
		expect(matching(/isBlockedAccountEmail\(/)).toEqual([
			"packages/database/auth/auth-options.ts",
			"packages/database/auth/creator-access.ts",
			"packages/database/auth/domain-utils.ts",
			"packages/database/auth/google-one-tap.ts",
		]);
		expect(matching(/isAccountAccessRefused\(/)).toEqual([
			"apps/web/app/api/desktop/[...route]/root.ts",
			"apps/web/app/api/utils.ts",
			"apps/web/lib/agent-token.ts",
			"apps/web/lib/developer-webhook-delivery.ts",
			"apps/web/lib/mcp-auth.ts",
			"packages/database/auth/creator-access.ts",
			"packages/web-backend/src/AgentAuth.ts",
			"packages/web-backend/src/Auth.ts",
		]);
	});
});
