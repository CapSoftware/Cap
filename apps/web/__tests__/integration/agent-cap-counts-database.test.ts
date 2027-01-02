import { createHash, randomUUID } from "node:crypto";
import * as Db from "@cap/database/schema";
import type { MySql2Database } from "drizzle-orm/mysql2";
import { describe, expect, it, vi } from "vitest";
import { hasTestDatabase, withTestDatabase } from "./test-database";

let database: MySql2Database;
vi.mock("server-only", () => ({}));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));
vi.mock("@cap/database", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/database")>()),
	db: () => database,
}));

const id = () => randomUUID().replaceAll("-", "").slice(0, 15);

const createCapWithFeedback = async () => {
	const userId = id();
	const orgId = id();
	const videoId = id();
	const token = `cap_cli_${randomUUID().replaceAll("-", "")}${"a".repeat(11)}`;
	await database.insert(Db.users).values({
		id: userId as never,
		email: `${userId}@example.com`,
		name: "Owner",
		activeOrganizationId: orgId as never,
	});
	await database
		.insert(Db.organizations)
		.values({ id: orgId as never, name: "Team", ownerId: userId as never });
	await database.insert(Db.agentApiKeys).values({
		id: id() as never,
		userId: userId as never,
		name: "Test agent",
		tokenHash: createHash("sha256").update(token).digest("hex"),
		scopes: ["caps:read"],
		expiresAt: new Date(Date.now() + 60 * 60 * 1000),
	} as never);
	await database.insert(Db.videos).values({
		id: videoId as never,
		ownerId: userId as never,
		orgId: orgId as never,
		name: "Recording",
	});
	await database.insert(Db.comments).values(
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

describe.runIf(hasTestDatabase)(
	"agent API Cap counts against a real database",
	() => {
		it("counts every comment it lists", () =>
			withTestDatabase(async (db) => {
				database = db;
				Object.assign(process.env, {
					NEXT_PUBLIC_WEB_URL: "http://localhost",
					WEB_URL: "http://localhost",
					DATABASE_URL: process.env.CAP_INFRA_TEST_DATABASE_URL,
					NEXTAUTH_SECRET: "synthetic-test-secret-that-is-long-enough",
					NEXTAUTH_URL: "http://localhost",
					CAP_AWS_BUCKET: "synthetic",
					CAP_AWS_REGION: "us-east-1",
					CAP_AWS_ACCESS_KEY: "synthetic",
					CAP_AWS_SECRET_KEY: "synthetic",
					NODE_ENV: "test",
				});
				const { GET } = await import("@/app/api/v1/[...route]/route");
				const { token, videoId } = await createCapWithFeedback();
				const read = async (path: string) => {
					const response = await GET(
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
			}));
	},
);
