import { createHash, randomUUID } from "node:crypto";
import * as Db from "@cap/database/schema";
import { drizzle, type MySql2Database } from "drizzle-orm/mysql2";
import { createPool, type Pool } from "mysql2/promise";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";

const fixture = vi.hoisted(() => ({ database: undefined as unknown }));

vi.mock("server-only", () => ({}));
vi.mock("@cap/database", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/database")>()),
	db: () => {
		if (!fixture.database) throw new Error("Test database is not connected.");
		return fixture.database;
	},
}));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));

const databaseUrl = process.env.CAP_INFRA_TEST_DATABASE_URL;
const id = () => randomUUID().replaceAll("-", "").slice(0, 15);
const database = () => fixture.database as MySql2Database;

const createCapWithFeedback = async () => {
	const userId = id();
	const orgId = id();
	const videoId = id();
	const token = `cap_cli_${randomUUID().replaceAll("-", "")}${"a".repeat(11)}`;
	await database()
		.insert(Db.users)
		.values({
			id: userId as never,
			email: `${userId}@example.com`,
			name: "Owner",
			activeOrganizationId: orgId as never,
		});
	await database()
		.insert(Db.organizations)
		.values({ id: orgId as never, name: "Team", ownerId: userId as never });
	await database()
		.insert(Db.agentApiKeys)
		.values({
			id: id() as never,
			userId: userId as never,
			name: "Test agent",
			tokenHash: createHash("sha256").update(token).digest("hex"),
			scopes: ["caps:read"],
			expiresAt: new Date(Date.now() + 60 * 60 * 1000),
		} as never);
	await database()
		.insert(Db.videos)
		.values({
			id: videoId as never,
			ownerId: userId as never,
			orgId: orgId as never,
			name: "Recording",
		});
	await database()
		.insert(Db.comments)
		.values(
			(["text", "video", "audio", "emoji"] as const).map((type) => ({
				id: id() as never,
				type,
				content: "hi",
				authorId: userId as never,
				videoId: videoId as never,
			})),
		);
	return { token, videoId };
};

describe.runIf(Boolean(databaseUrl))(
	"agent API Cap counts against a real database",
	() => {
		let pool: Pool;
		let v1: typeof import("@/app/api/v1/[...route]/route").GET;

		beforeAll(async () => {
			if (!databaseUrl) throw new Error("Missing isolated test database URL.");
			const url = new URL(databaseUrl);
			if (
				url.protocol !== "mysql:" ||
				!["127.0.0.1", "localhost", "[::1]"].includes(url.hostname) ||
				!/^\/cap_infra_[a-z0-9_]+$/.test(url.pathname)
			)
				throw new Error("These tests require a session-scoped local database.");
			pool = createPool({ uri: databaseUrl, connectionLimit: 4 });
			fixture.database = drizzle(pool);
			Object.assign(process.env, {
				NEXT_PUBLIC_WEB_URL: "http://localhost",
				WEB_URL: "http://localhost",
				DATABASE_URL: databaseUrl,
				NEXTAUTH_SECRET: "synthetic-test-secret-that-is-long-enough",
				NEXTAUTH_URL: "http://localhost",
				CAP_AWS_BUCKET: "synthetic",
				CAP_AWS_REGION: "us-east-1",
				CAP_AWS_ACCESS_KEY: "synthetic",
				CAP_AWS_SECRET_KEY: "synthetic",
				NODE_ENV: "test",
			});
			({ GET: v1 } = await import("@/app/api/v1/[...route]/route"));
		});

		afterAll(async () => {
			await pool?.end();
		});

		it("counts every comment it lists", async () => {
			const { token, videoId } = await createCapWithFeedback();
			const read = async (path: string) => {
				const response = await v1(
					new Request(`http://localhost/api/v1${path}`, {
						headers: { Authorization: `Bearer ${token}` },
					}),
				);
				expect(response.status).toBe(200);
				return response.json();
			};

			const { comments } = await read(`/caps/${videoId}/comments`);
			expect(comments).toHaveLength(3);

			const counts = { comments: 3, reactions: 1 };
			expect(await read("/caps")).toMatchObject({
				caps: [{ id: videoId, counts }],
			});
			expect(await read(`/caps/${videoId}`)).toMatchObject({ counts });
		});
	},
);
