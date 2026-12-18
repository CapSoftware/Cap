import { gzipSync } from "node:zlib";
import { Context, Effect } from "effect";
import type { ReactElement } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import CapsPage from "@/app/(org)/dashboard/caps/page";

const videoCount = Number(process.env.CAP_CAPS_VIDEOS ?? 2);
const folderCount = Number(process.env.CAP_CAPS_FOLDERS ?? 2);

const mocks = vi.hoisted(() => ({ query: vi.fn() }));

vi.mock("server-only", () => ({}));
vi.mock("@cap/database", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	return { db: () => drizzle(mocks.query) };
});
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => ({ id: "owner", activeOrganizationId: "org-1" }),
}));
vi.mock("@cap/env", () => ({ serverEnv: () => ({}) }));
vi.mock("@cap/web-backend", async () => {
	const { resolveEffectiveVideoRules } = await import(
		"../../../../packages/web-backend/src/Videos/EffectiveVideoRules"
	);
	return {
		Database: Context.GenericTag("CapsPayloadDatabase"),
		ImageUploads: Context.GenericTag("CapsPayloadImageUploads"),
		resolveEffectiveVideoRules,
	};
});
vi.mock("@/lib/server", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	const client = drizzle(mocks.query);
	return {
		runPromise: <A, E>(effect: Effect.Effect<A, E, unknown>) =>
			effect.pipe(
				Effect.provideService(Context.GenericTag("CapsPayloadDatabase"), {
					use: <T>(callback: (db: typeof client) => Promise<T>) =>
						Effect.promise(() => callback(client)),
				}),
				Effect.provideService(Context.GenericTag("CapsPayloadImageUploads"), {
					resolveImageUrl: (key: string) => Effect.succeed(key),
				}),
				Effect.runPromise,
			),
	};
});
vi.mock("@/lib/seeded-thumbnails", () => ({
	seedThumbnailUrls: () => undefined,
}));
vi.mock("@/app/(org)/dashboard/caps/Caps", () => ({ Caps: () => null }));

function rowsFor(query: string) {
	if (query.startsWith("select count(")) return [[videoCount, 0]];
	if (query.includes("from `folders`")) {
		return Array.from({ length: folderCount }, (_, index) => [
			`folder-${index}`,
			`Folder ${index}`,
			"normal",
			false,
			null,
			"2026-12-18 00:00:00",
			0,
		]);
	}
	if (query.includes("from `space_videos`")) return [];
	if (query.includes("from `shared_videos`")) return [];
	if (query.includes("from `organizations`")) return [];
	if (query.includes(" group by ")) {
		return Array.from({ length: videoCount }, (_, index) => [
			`video-${index}`,
			"owner",
			`Cap ${index}`,
			"2026-12-18 12:00:00",
			null,
			{ type: "webMP4" },
			false,
			600,
			true,
			0,
			0,
			[],
			"Owner",
			"2026-12-18 12:00:00",
			false,
			false,
			null,
			null,
		]);
	}
	return [];
}

async function loadPage() {
	const element = (await CapsPage({
		params: Promise.resolve({}),
		searchParams: Promise.resolve({}),
	})) as ReactElement<{
		data: Array<Record<string, unknown>>;
		folders: Array<Record<string, unknown>>;
	}>;
	return element.props;
}

beforeEach(() => {
	mocks.query.mockReset().mockImplementation(async (query: string) => ({
		rows: rowsFor(query),
	}));
});

describe("Caps page payload", () => {
	it("passes folders once instead of embedding them in every Cap", async () => {
		const props = await loadPage();
		const serialized = JSON.stringify(props);

		if (process.env.CAP_CAPS_BENCH) {
			console.log(
				JSON.stringify({
					videos: videoCount,
					folders: folderCount,
					payloadBytes: serialized.length,
					gzipBytes: gzipSync(serialized).length,
				}),
			);
		}

		expect(props.data).toHaveLength(videoCount);
		expect(props.folders).toHaveLength(folderCount);
		for (const cap of props.data) {
			expect(cap).not.toHaveProperty("foldersData");
		}
		expect(serialized).not.toContain('"foldersData"');
	});
});
