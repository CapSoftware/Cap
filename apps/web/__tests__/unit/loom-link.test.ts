import { Context, Effect } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";

type Access = "allowed" | "denied" | "password";
type Import = { id: string; orgId: string; access: Access };

const state = vi.hoisted(() => ({
	isCap: "false",
	host: "cap.example.com",
	viewer: null as { id: string; activeOrganizationId: string } | null,
	memberships: [] as string[],
	imports: [] as Import[],
	queries: [] as { sql: string; params: unknown[] }[],
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/env", () => ({
	buildEnv: {
		get NEXT_PUBLIC_IS_CAP() {
			return state.isCap;
		},
		NEXT_PUBLIC_WEB_URL: "https://cap.example.com",
	},
	serverEnv: () => ({ WEB_URL: "https://cap.example.com" }),
}));
vi.mock("@cap/database", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	const client = drizzle(async (sql, params) => {
		state.queries.push({ sql, params });
		if (sql.includes("from `organization_members`"))
			return { rows: state.memberships.map((id) => [id]) };
		if (sql.includes("from `organizations`"))
			return {
				rows: params.includes("videos.example.com")
					? [["org-domain", "2026-01-01 00:00:00"]]
					: [],
			};
		if (sql.includes("from `imported_videos`")) {
			const searched = params.slice(0, params.indexOf("loom"));
			return {
				rows: state.imports
					.filter(
						({ orgId }) =>
							!sql.includes("`imported_videos`.`orgId` in (") ||
							searched.includes(orgId),
					)
					.map(({ id }) => [id]),
			};
		}
		throw new Error(`Unexpected query: ${sql}`);
	});
	return { db: () => client };
});
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => state.viewer,
}));
vi.mock("@cap/web-backend", async () => {
	const { Context } = await import("effect");
	return {
		VideosPolicy: Context.GenericTag("LoomLinkPolicy"),
		provideOptionalAuth: <A, E, R>(effect: Effect.Effect<A, E, R>) => effect,
	};
});
vi.mock("@/lib/server", () => ({
	runPromise: <A, E>(effect: Effect.Effect<A, E, unknown>) =>
		effect.pipe(
			Effect.provideService(Context.GenericTag("LoomLinkPolicy"), {
				canView: (id: string) => {
					const access = state.imports.find((row) => row.id === id)?.access;
					if (access === "allowed") return Effect.void;
					return Effect.fail({
						_tag:
							access === "password"
								? "VerifyVideoPasswordError"
								: "PolicyDenied",
					});
				},
			}),
			Effect.runPromise,
		),
}));
vi.mock("next/headers", () => ({
	headers: async () => new Headers({ host: state.host }),
}));
vi.mock("next/navigation", () => ({
	redirect: (url: string) => {
		throw new Error(`redirect:${url}`);
	},
	notFound: () => {
		throw new Error("not-found");
	},
}));

import { followLoomLink } from "@/lib/loom-link";
import { isLoomLinkPath, parseLoomLinkSlug } from "@/lib/loom-link-path";

const loomId = "0123456789abcdef0123456789abcdef";
const loginRedirect = `redirect:/login?next=${encodeURIComponent(`/share/${loomId}`)}`;

const follow = (
	input: { slug?: string; time?: string | string[]; view?: "s" | "embed" } = {},
) =>
	followLoomLink({
		slug: input.slug ?? loomId,
		time: input.time,
		view: input.view ?? "s",
	}).catch((error: Error) => error.message);

const signIn = (activeOrganizationId = "org-1") => {
	state.viewer = { id: "viewer", activeOrganizationId };
};

beforeEach(() => {
	state.isCap = "false";
	state.host = "cap.example.com";
	state.viewer = null;
	state.memberships = [];
	state.imports = [{ id: "video-1", orgId: "org-1", access: "allowed" }];
	state.queries = [];
});

describe("Loom link paths", () => {
	it.each([
		[loomId, loomId],
		[`Quarterly-Review-${loomId}`, loomId],
		[loomId.toUpperCase(), loomId],
		["0123456789abcde", null],
		[`${loomId}0`, null],
		[`${loomId}-notes`, null],
		["", null],
	])("reads the Loom ID from %j", (slug, expected) => {
		expect(parseLoomLinkSlug(slug)).toBe(expected);
	});

	it.each([
		[`/share/${loomId}`, true],
		[`/embed/Demo-${loomId}`, true],
		["/embed/0123456789abcde", false],
		["/share/anything", false],
		[`/share/${loomId}/edit`, false],
		[`/dashboard/${loomId}`, false],
	])("matches %s: %s", (path, expected) => {
		expect(isLoomLinkPath(path)).toBe(expected);
	});
});

describe("Loom links on a self-hosted instance", () => {
	it("opens the imported video without a session", async () => {
		expect(await follow()).toBe("redirect:/s/video-1");
		expect(await follow({ view: "embed" })).toBe("redirect:/embed/video-1");
	});

	it.each([
		["80", "?t=80"],
		["80s", "?t=80"],
		["1m20s", "?t=80"],
		["2m", "?t=120"],
		[["15", "30"], "?t=15"],
		["0", ""],
		["", ""],
		["//example.com", ""],
	])("turns the Loom start time %j into %j", async (time, query) => {
		expect(await follow({ time })).toBe(`redirect:/s/video-1${query}`);
	});

	it("leaves a missing password to the share page", async () => {
		state.imports = [{ id: "video-1", orgId: "org-1", access: "password" }];
		expect(await follow()).toBe("redirect:/s/video-1");
	});

	it("skips an import the viewer may not open", async () => {
		state.imports = [
			{ id: "video-1", orgId: "org-1", access: "denied" },
			{ id: "video-2", orgId: "org-2", access: "allowed" },
		];
		expect(await follow()).toBe("redirect:/s/video-2");
	});

	it("prefers the viewer's active organization", async () => {
		signIn("org-2");
		await follow();
		const query = state.queries.at(-1);
		expect(query?.sql).toContain("order by `imported_videos`.`orgId` = ? desc");
		expect(query?.params.at(-1)).toBe("org-2");
	});

	it.each<[string, Import[]]>([
		["private", [{ id: "video-1", orgId: "org-1", access: "denied" }]],
		["never imported", []],
	])("gives the same answer for a video that is %s", async (_, imports) => {
		state.imports = imports;
		expect(await follow()).toBe(loginRedirect);
		expect(await follow({ view: "embed" })).toBe("not-found");
		signIn();
		expect(await follow()).toBe("not-found");
	});

	it("rejects a malformed ID before any query", async () => {
		expect(await follow({ slug: "not-a-loom-id" })).toBe("not-found");
		expect(state.queries).toEqual([]);
	});
});

describe("Loom links on Cap Cloud", () => {
	beforeEach(() => {
		state.isCap = "true";
		state.imports = [
			{ id: "video-other", orgId: "org-other", access: "allowed" },
			{ id: "video-1", orgId: "org-1", access: "allowed" },
			{ id: "video-domain", orgId: "org-domain", access: "allowed" },
		];
	});

	it("only searches the viewer's organizations", async () => {
		signIn();
		state.memberships = ["org-1"];
		expect(await follow()).toBe("redirect:/s/video-1");
		state.memberships = [];
		expect(await follow()).toBe("not-found");
	});

	it("asks a signed-out viewer to sign in without a lookup", async () => {
		expect(await follow()).toBe(loginRedirect);
		expect(state.queries).toEqual([]);
	});

	it("only searches the organization that owns the custom domain", async () => {
		state.host = "videos.example.com";
		expect(await follow()).toBe("redirect:/s/video-domain");
	});

	it("sends a restricted video on a custom domain to the main origin", async () => {
		state.host = "videos.example.com";
		state.imports = [
			{ id: "video-domain", orgId: "org-domain", access: "denied" },
		];
		expect(await follow({ time: "80s" })).toBe(
			`redirect:https://cap.example.com/share/${loomId}?t=80`,
		);
		expect(await follow({ view: "embed" })).toBe("not-found");
	});
});
