import { createHash, randomUUID } from "node:crypto";
import { videos } from "@cap/database/schema";
import type { Database, Storage } from "@cap/web-backend";
import type { User, Video } from "@cap/web-domain";
import { and, eq } from "drizzle-orm";
import { Effect, Either, Option } from "effect";
import { isStorageObjectNotFound } from "@/lib/storage-not-found";

type Bucket = Pick<
	Effect.Effect.Success<ReturnType<typeof Storage.getAccessForVideo>>[0],
	"getObject" | "putObject" | "provider"
>;
type Segments = Extract<
	typeof videos.$inferSelect.source,
	{ type: "desktopSegments" }
>;
type Status = "busy" | "conflict" | "published" | "saved";

const WRITE_LEASE_MS = 5 * 60_000;

export const saveMobileManifest = Effect.fn("Mobile.saveManifest")(function* (
	database: Pick<Database, "use">,
	bucket: Bucket,
	videoId: Video.VideoId,
	ownerId: User.UserId,
	key: string,
	manifest: string,
	managedBucket: boolean,
) {
	const digest = createHash("sha256").update(manifest).digest("hex");
	const owned = and(eq(videos.id, videoId), eq(videos.ownerId, ownerId));
	const id = randomUUID();

	// Drive may need another database connection for storage. Serialize writers
	// without holding the video lock or a connection across storage calls.
	const withSource = (change: (source: Segments) => Segments | Status) =>
		database.use((db) =>
			db.transaction(async (tx) => {
				const [row] = await tx
					.select({ source: videos.source })
					.from(videos)
					.where(owned)
					.for("update");
				if (row?.source.type === "desktopMP4") return "published" as const;
				if (row?.source.type !== "desktopSegments") return "conflict" as const;
				const next = change(row.source);
				if (typeof next === "string") return next;
				await tx.update(videos).set({ source: next }).where(owned);
				return "updated" as const;
			}),
		);
	const reserve = (source: Segments) => ({
		...source,
		mobileManifestWrite: { id, expiresAt: Date.now() + WRITE_LEASE_MS },
	});
	const claim = yield* withSource((source) => {
		const { mobileManifestWrite: pending, mobileManifestSha256: saved } =
			source;
		if (saved && saved !== digest) return "conflict";
		if (pending && pending.expiresAt > Date.now()) return "busy";
		return reserve(source);
	});
	if (claim !== "updated") return claim;

	const renew = withSource((source) =>
		source.mobileManifestWrite?.id === id ? reserve(source) : "busy",
	);
	const result = yield* Effect.gen(function* () {
		const existing = yield* bucket
			.getObject(key)
			.pipe(
				Effect.catchIf(isStorageObjectNotFound, () =>
					Effect.succeed(Option.none<string>()),
				),
			);
		if (Option.isSome(existing)) {
			return existing.value === manifest
				? ("saved" as const)
				: ("conflict" as const);
		}
		const current = yield* renew;
		if (current !== "updated") return current;
		const conditional = managedBucket && bucket.provider === "s3";
		if (!conditional) {
			yield* Effect.forkScoped(
				Effect.sleep("1 minute").pipe(
					Effect.zipRight(renew),
					Effect.catchAll(Effect.logWarning),
					Effect.forever,
				),
			);
		}
		yield* bucket.putObject(key, manifest, {
			contentType: "application/json",
			contentLength: Buffer.byteLength(manifest),
			...(conditional ? { ifNoneMatch: "*" } : {}),
		});
		return "saved" as const;
	}).pipe(Effect.scoped, Effect.either);

	const finished = yield* withSource(({ mobileManifestWrite, ...source }) => {
		if (mobileManifestWrite?.id !== id) return "busy";
		if (Either.isRight(result) && result.right === "saved")
			source.mobileManifestSha256 = digest;
		return source;
	});
	if (finished !== "updated") return finished;
	return yield* result;
});
