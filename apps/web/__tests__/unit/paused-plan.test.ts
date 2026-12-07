import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	query: vi.fn(),
	stored: null as unknown[] | null,
}));

vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: "true" },
	serverEnv: () => ({}),
}));
vi.mock("@cap/database", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	const client = drizzle(mocks.query);
	return { db: () => client };
});

import type { User } from "@cap/web-domain";
import { recordPauseFromStripe } from "@/lib/paused-plan";

const USER = "user-1" as User.UserId;
const STARTS = 1_800_000_000;
const RESUMES = STARTS + 60 * 86400;

const writes = () =>
	mocks.query.mock.calls.filter(([sql]) =>
		String(sql).startsWith("insert into `subscription_retention`"),
	);

const subscription = (metadata: Record<string, string>) => ({
	id: "sub_1",
	pause_collection: {
		behavior: "void" as const,
		resumes_at: RESUMES,
	},
	metadata,
});

beforeEach(() => {
	mocks.stored = null;
	mocks.query.mockReset().mockImplementation(async (sql: string) => {
		if (sql.startsWith("select"))
			return { rows: mocks.stored ? [mocks.stored] : [] };
		return { rows: [{ affectedRows: 1, insertId: 0 }] };
	});
});

describe("recordPauseFromStripe", () => {
	it("saves a pause chosen in Cap that the database is missing", async () => {
		await recordPauseFromStripe(
			USER,
			subscription({ cap_pause_starts_at: String(STARTS) }),
		);
		expect(writes()).toHaveLength(1);
		const [, params] = writes()[0] ?? [];
		expect(params).toContain(USER);
		expect(params).toContain("sub_1");
	});

	it("leaves an up to date record alone so its reminder mark survives", async () => {
		mocks.stored = ["sub_1", "2027-01-15 08:00:00", "2027-03-16 08:00:00"];
		const startsAt = Date.parse("2027-01-15T08:00:00Z") / 1000;
		await recordPauseFromStripe(USER, {
			id: "sub_1",
			pause_collection: {
				behavior: "void",
				resumes_at: Date.parse("2027-03-16T08:00:00Z") / 1000,
			},
			metadata: { cap_pause_starts_at: String(startsAt) },
		});
		expect(writes()).toHaveLength(0);
	});

	it("ignores pauses set outside Cap", async () => {
		await recordPauseFromStripe(USER, subscription({}));
		expect(mocks.query).not.toHaveBeenCalled();
	});
});
