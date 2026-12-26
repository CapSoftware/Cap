import { organizations } from "@cap/database/schema";
import { getTableColumns } from "drizzle-orm";
import { Context, Effect } from "effect";
import { expect, it, vi } from "vitest";
import {
	getDashboardData,
	getDashboardSpacesData,
} from "@/app/(org)/dashboard/dashboard-data";

const { query, sign } = vi.hoisted(() => ({ query: vi.fn(), sign: vi.fn() }));

vi.mock("server-only", () => ({}));
vi.mock("@cap/utils", () => ({ userIsPro: () => false }));
vi.mock("@cap/env", () => ({ buildEnv: {} }));
vi.mock("@cap/database", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	const client = drizzle(query);
	return { db: () => client };
});
vi.mock("@cap/web-backend", async () => {
	const { Database } = await import("@cap/web-backend/src/Database");
	return { Database, ImageUploads: Context.GenericTag("DashboardImages") };
});
vi.mock("@/lib/server", async () => {
	const { Database } = await import("@cap/web-backend/src/Database");
	return {
		runPromise: <A, E>(effect: Effect.Effect<A, E, unknown>) =>
			effect.pipe(
				Effect.provide(Database.Default),
				Effect.provideService(Context.GenericTag("DashboardImages"), {
					resolveImageUrl: (key: string) => Effect.sync(() => sign(key)),
				}),
				Effect.runPromise,
			),
	};
});

const user = {
	id: "owner",
	activeOrganizationId: "team",
} as Parameters<typeof getDashboardData>[0];

function organization(id: string, iconUrl: string | null) {
	const row: Record<string, unknown> = {
		id,
		name: id,
		ownerId: user.id,
		iconUrl,
	};
	return Object.values(getTableColumns(organizations)).map(
		(column) => row[column.name] ?? null,
	);
}

it("signs the active icon once per dashboard load for the switcher and All space", async () => {
	query.mockImplementation(async (sql: string) => ({
		rows: sql.includes("from `organizations`")
			? [organization("other", "other.png"), organization("team", "team.png")]
			: [],
	}));
	sign.mockImplementation(
		(key: string) => `${key}?signed=${sign.mock.calls.length}`,
	);

	for (const load of [1, 2]) {
		const { organizationSelect, spacesData } = await getDashboardData(user);
		const active = organizationSelect.find(
			({ organization }) => organization.id === "team",
		);
		expect(sign).toHaveBeenCalledTimes(load * 2);
		expect(sign).toHaveBeenCalledWith("other.png");
		expect(active?.organization.iconUrl).toMatch(/^team\.png\?signed=/);
		expect(spacesData[0]?.iconUrl).toBe(active?.organization.iconUrl);
	}
});

it("resolves a standalone All space icon and skips missing icons", async () => {
	query.mockResolvedValue({ rows: [] });
	query.mockResolvedValueOnce({ rows: [organization("team", "team.png")] });
	sign.mockReturnValue("signed.png");
	expect((await getDashboardSpacesData(user))[0]?.iconUrl).toBe("signed.png");

	query.mockResolvedValueOnce({ rows: [organization("team", null)] });
	const { organizationSelect, spacesData } = await getDashboardData(user);
	expect(organizationSelect[0]?.organization.iconUrl).toBeNull();
	expect(spacesData[0]?.iconUrl).toBeNull();
	expect(sign).toHaveBeenCalledTimes(1);
});
