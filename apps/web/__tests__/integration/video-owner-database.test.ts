import { verifyPassword } from "@cap/database/crypto";
import { nanoId } from "@cap/database/helpers";
import * as Db from "@cap/database/schema";
import { Organisation, User, Video } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import type { MySql2Database } from "drizzle-orm/mysql2";
import { expect, it, vi } from "vitest";
import { editDate } from "@/actions/videos/edit-date";
import {
	removeVideoPassword,
	setVideoPassword,
} from "@/actions/videos/password";
import { updateVideoSettings } from "@/actions/videos/settings";
import { app } from "@/app/api/upload/[...route]/signed";
import { hasTestDatabase, withTestDatabase } from "./test-database";

let database: MySql2Database;
let viewer: User.UserId;
vi.mock("server-only", () => ({}));
vi.mock("@cap/database", () => ({ db: () => database }));
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => ({ id: viewer }),
}));
vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_WEB_URL: "https://example.com" },
	serverEnv: () => ({ WEB_URL: "https://example.com" }),
}));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));
vi.mock("@cap/utils", () => ({ userIsPro: () => true }));
vi.mock("@/lib/server", async () => ({
	runPromise: (await import("effect")).Effect.runPromise,
}));
vi.mock("@cap/web-backend", async () => {
	const { Effect } = await import("effect");
	return {
		Storage: {
			getAccessForVideo: () =>
				Effect.succeed([
					{
						createUploadTarget: (key: string) =>
							Effect.succeed({
								type: "put",
								url: `https://upload.example.com/${key}`,
							}),
					},
				]),
		},
	};
});

it.runIf(hasTestDatabase)(
	"only lets the owner update a Cap and request upload URLs",
	async () => {
		await withTestDatabase(async (db) => {
			database = db;
			const owner = User.UserId.make(nanoId());
			const organizationOwner = User.UserId.make(nanoId());
			const orgId = Organisation.OrganisationId.make(nanoId());
			const videoId = Video.VideoId.make(nanoId());
			const otherId = Video.VideoId.make(nanoId());
			await db.insert(Db.users).values(
				[owner, organizationOwner].map((id) => ({
					id,
					email: `${id}@example.com`,
					activeOrganizationId: orgId,
				})),
			);
			await db
				.insert(Db.organizations)
				.values({ id: orgId, name: "Test", ownerId: organizationOwner });
			await db.insert(Db.organizationMembers).values({
				id: nanoId(),
				organizationId: orgId,
				userId: owner,
				role: "member",
			});
			await db.insert(Db.videos).values([
				{
					id: videoId,
					orgId,
					ownerId: owner,
					settings: { disableReactions: true },
				},
				{ id: otherId, orgId, ownerId: organizationOwner },
			]);
			const read = async (id: Video.VideoId) => {
				const [row] = await db
					.select()
					.from(Db.videos)
					.where(eq(Db.videos.id, id));
				if (!row) throw new Error("Missing test video");
				return row;
			};
			const before = await read(videoId);
			const other = await read(otherId);
			const password = nanoId();
			const date = "2020-01-01T00:00:00.000Z";
			const settings = { disableComments: true };
			const upload = (batch: boolean) =>
				app.request(
					batch ? "https://example.com/batch" : "https://example.com/",
					{
						method: "POST",
						headers: {
							"content-type": "application/json",
							origin: "https://example.com",
						},
						body: JSON.stringify(
							batch
								? { videoId, subpaths: ["result.mp4"] }
								: { videoId, subpath: "result.mp4", method: "put" },
						),
					},
				);
			viewer = organizationOwner;
			expect(await setVideoPassword(videoId, password)).toMatchObject({
				success: false,
			});
			await expect(updateVideoSettings(videoId, settings)).rejects.toThrow(
				/permission/i,
			);
			await expect(editDate(videoId, date)).rejects.toThrow(/permission/i);
			expect((await upload(true)).status).toBe(403);
			expect((await upload(false)).status).toBe(403);
			expect(await read(videoId)).toEqual(before);
			expect(await read(otherId)).toEqual(other);

			viewer = owner;
			expect(await setVideoPassword(videoId, password)).toMatchObject({
				success: true,
			});
			const protectedVideo = await read(videoId);
			expect(
				await verifyPassword(protectedVideo.password ?? "", password),
			).toBe(true);
			viewer = organizationOwner;
			expect(await removeVideoPassword(videoId)).toMatchObject({
				success: false,
			});
			expect(await read(videoId)).toEqual(protectedVideo);

			viewer = owner;
			expect(await removeVideoPassword(videoId)).toMatchObject({
				success: true,
			});
			await updateVideoSettings(videoId, settings);
			await editDate(videoId, date);
			const single = await upload(false);
			expect(single.status).toBe(200);
			expect(await single.json()).toMatchObject({
				presignedPutData: {
					url: `https://upload.example.com/${owner}/${videoId}/result.mp4`,
				},
			});
			const response = await upload(true);
			expect(response.status).toBe(200);
			expect(await response.json()).toMatchObject({
				urls: {
					"result.mp4": `https://upload.example.com/${owner}/${videoId}/result.mp4`,
				},
			});
			expect(await read(videoId)).toEqual({
				...before,
				password: null,
				settings: { ...before.settings, ...settings },
				metadata: { customCreatedAt: date },
				effectiveCreatedAt: new Date(date),
				updatedAt: expect.any(Date),
			});
			expect(await read(otherId)).toEqual(other);
		});
	},
);
