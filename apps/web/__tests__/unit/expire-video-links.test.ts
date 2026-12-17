import { Video } from "@cap/web-domain";
import { describe, expect, it, vi } from "vitest";

vi.mock("server-only", () => ({}));
vi.mock("@/lib/server", () => ({ runPromise: vi.fn() }));

import {
	type ExpireVideoLinksDeps,
	expireDueVideoLinks,
} from "@/lib/expire-video-links";

const NOW = new Date("2026-12-17T18:00:00.000Z");

describe("expireDueVideoLinks", () => {
	it("executes private, archive, and delete actions in a batch", async () => {
		const deps: ExpireVideoLinksDeps = {
			listDueVideos: vi.fn(async () => [
				{
					id: Video.VideoId.make("v-priv"),
					linkExpiryAction: "private" as const,
				},
				{
					id: Video.VideoId.make("v-arch"),
					linkExpiryAction: "archive" as const,
				},
				{
					id: Video.VideoId.make("v-del"),
					linkExpiryAction: "delete" as const,
				},
			]),
			applyPrivate: vi.fn(async () => true),
			applyArchive: vi.fn(async () => true),
			applyDelete: vi.fn(async () => true),
			clearUnknownAction: vi.fn(async () => {}),
			onError: vi.fn(),
		};

		const result = await expireDueVideoLinks({ now: NOW, limit: 25, deps });

		expect(result).toEqual({
			madePrivate: 1,
			archived: 1,
			deleted: 1,
			skipped: 0,
			failed: 0,
		});
		expect(deps.listDueVideos).toHaveBeenCalledWith(NOW, 25);
		expect(deps.applyPrivate).toHaveBeenCalledWith("v-priv", NOW);
		expect(deps.applyArchive).toHaveBeenCalledWith("v-arch", NOW);
		expect(deps.applyDelete).toHaveBeenCalledWith("v-del", NOW);
		expect(deps.onError).not.toHaveBeenCalled();
	});

	it("counts raced rows and unknown actions as skipped", async () => {
		const deps: ExpireVideoLinksDeps = {
			listDueVideos: vi.fn(async () => [
				{
					id: Video.VideoId.make("v-raced"),
					linkExpiryAction: "private" as const,
				},
				{ id: Video.VideoId.make("v-null"), linkExpiryAction: null },
			]),
			applyPrivate: vi.fn(async () => false),
			applyArchive: vi.fn(async () => true),
			applyDelete: vi.fn(async () => true),
			clearUnknownAction: vi.fn(async () => {}),
			onError: vi.fn(),
		};

		const result = await expireDueVideoLinks({ now: NOW, deps });

		expect(result).toEqual({
			madePrivate: 0,
			archived: 0,
			deleted: 0,
			skipped: 2,
			failed: 0,
		});
		expect(deps.clearUnknownAction).toHaveBeenCalledWith("v-null", NOW);
	});

	it("isolates failures so one throwing video does not stop later rows", async () => {
		const boom = new Error("storage offline");
		const deps: ExpireVideoLinksDeps = {
			listDueVideos: vi.fn(async () => [
				{
					id: Video.VideoId.make("v-fail"),
					linkExpiryAction: "delete" as const,
				},
				{
					id: Video.VideoId.make("v-ok"),
					linkExpiryAction: "archive" as const,
				},
			]),
			applyPrivate: vi.fn(async () => true),
			applyArchive: vi.fn(async () => true),
			applyDelete: vi.fn(async () => {
				throw boom;
			}),
			clearUnknownAction: vi.fn(async () => {}),
			onError: vi.fn(),
		};

		const result = await expireDueVideoLinks({ now: NOW, deps });

		expect(result).toEqual({
			madePrivate: 0,
			archived: 1,
			deleted: 0,
			skipped: 0,
			failed: 1,
		});
		expect(deps.onError).toHaveBeenCalledWith("v-fail", boom);
	});
});
