import { Database } from "@cap/web-backend";
import { Video } from "@cap/web-domain";
import { drizzle } from "drizzle-orm/mysql-proxy";
import { Effect } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { updateAgentCap } from "@/lib/agent-write";

vi.mock("server-only", () => ({}));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));
vi.mock("@/lib/sync-video-storage-names", () => ({
	enqueueVideoStorageNameSync: vi.fn(async () => {}),
}));

const query = vi.fn();
const videoId = Video.VideoId.make("video");
// The proxy driver has no transactions; run the callback on the proxy itself.
const proxy = drizzle(query);
const client = {
	transaction: <T>(callback: (tx: typeof proxy) => Promise<T>) =>
		callback(proxy),
};

const videoUpdates = () =>
	query.mock.calls.filter(([statement]) =>
		String(statement).startsWith("update `videos`"),
	);

const update = (isPublic: boolean) =>
	Effect.runPromise(
		updateAgentCap({
			videoId,
			principal: { id: "agent-user" } as never,
			title: undefined,
			public: isPublic,
			idempotencyKey: `key-${isPublic}`,
			requestId: "request",
		}).pipe(
			Effect.provideService(Database, {
				use: <T>(cb: (db: never) => Promise<T>) =>
					Effect.promise(() => cb(client as never)),
			} as never),
		),
	);

beforeEach(() => {
	query.mockReset();
	query.mockImplementation(async (statement: string) => {
		if (statement.startsWith("select") && statement.includes("agent_api")) {
			return {
				rows: [
					[
						"record",
						"agent-user",
						"update_cap",
						"hash",
						"hash",
						"pending",
						null,
						null,
						"2020-01-01 00:00:00",
						"2020-01-01 00:00:00",
						"2020-01-01 00:00:00",
					],
				],
			};
		}
		if (statement.startsWith("select") && statement.includes("`videos`")) {
			return { rows: [["Cap", 1, null]] };
		}
		return { rows: [{ affectedRows: 1, insertId: 0 }] };
	});
});

describe("agent Cap visibility", () => {
	it("clears the link access override when a Cap is made private", async () => {
		await update(false);

		const updates = videoUpdates();
		expect(updates).toHaveLength(1);
		expect(updates[0]?.[0]).toContain("JSON_MERGE_PATCH");
		expect(updates[0]?.[1]).toContain(JSON.stringify({ linkAccess: null }));
	});

	it("keeps the link access override when a Cap is made public", async () => {
		await update(true);

		const updates = videoUpdates();
		expect(updates).toHaveLength(1);
		expect(updates[0]?.[0]).not.toContain("JSON_MERGE_PATCH");
	});
});
