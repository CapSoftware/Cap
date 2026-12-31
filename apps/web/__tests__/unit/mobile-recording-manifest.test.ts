import { videos } from "@cap/database/schema";
import type { DbClient } from "@cap/web-backend";
import { S3Error, StorageError, User, Video } from "@cap/web-domain";
import { type SQL, sql } from "drizzle-orm";
import { MySqlDialect } from "drizzle-orm/mysql-core";
import { Effect, Option } from "effect";
import { expect, it } from "vitest";
import { saveMobileManifest } from "@/lib/mobile-recording-manifest";

type Source = typeof videos.$inferSelect.source;

const original = JSON.stringify({
	video_segments: [{ index: 1, duration: 2 }],
});
const changed = JSON.stringify({ video_segments: [{ index: 1, duration: 3 }] });

function recording(
	initial: Source = { type: "desktopSegments" },
	provider: "s3" | "googleDrive" = "s3",
	managed = true,
) {
	const state = {
		source: initial,
		stored: undefined as string | undefined,
		readError: undefined as unknown,
		writeError: false,
		sessionRejected: false,
		loseResponse: false,
		writes: 0,
		conditionalError: undefined as unknown,
		timestamps: [] as string[],
		onRead: () => {},
		beforeWrite: async () => {},
	};
	let locked = false;
	const tx = {
		select: () => ({
			from: () => ({
				where: () => ({
					for: (lock: string) => {
						expect(lock).toBe("update");
						return [{ source: state.source }];
					},
				}),
			}),
		}),
		update: () => ({
			set: (values: { source: Source; updatedAt?: SQL }) => ({
				where: () => {
					state.source = values.source;
					state.timestamps.push(
						values.updatedAt
							? new MySqlDialect().sqlToQuery(values.updatedAt).sql
							: "automatic",
					);
				},
			}),
		}),
	};
	const db = {
		transaction: async <T>(run: (transaction: typeof tx) => Promise<T>) => {
			locked = true;
			try {
				return await run(tx);
			} finally {
				locked = false;
			}
		},
	} as unknown as DbClient;
	const database = {
		use: <T>(run: (db: DbClient) => Promise<T>) =>
			Effect.promise(() => run(db)),
	};
	const bucket = {
		provider,
		getObject: () =>
			Effect.suspend(() => {
				expect(locked).toBe(false);
				state.onRead();
				if (state.readError)
					return Effect.fail(new StorageError({ cause: state.readError }));
				return Effect.succeed(Option.fromNullable(state.stored));
			}),
		putObject: (
			_key: string,
			body: unknown,
			fields?: { ifNoneMatch?: string },
		) =>
			Effect.gen(function* () {
				expect(locked).toBe(false);
				state.writes++;
				if (state.conditionalError && fields?.ifNoneMatch === "*")
					return yield* Effect.fail(
						new StorageError({ cause: state.conditionalError }),
					);
				expect(fields?.ifNoneMatch).toBe(
					provider === "s3" && managed && !state.conditionalError
						? "*"
						: undefined,
				);
				if (state.sessionRejected)
					return yield* Effect.fail(
						new StorageError({
							cause: new Error("session rejected"),
							writeNotStarted: true,
						}),
					);
				yield* Effect.promise(state.beforeWrite);
				if (!state.writeError) state.stored = String(body);
				if (state.writeError || state.loseResponse)
					return yield* Effect.fail(new StorageError({ cause: "PUT failed" }));
			}),
	};
	const save = (manifest: string) =>
		Effect.runPromise(
			saveMobileManifest(
				database,
				bucket,
				Video.VideoId.make("recording"),
				User.UserId.make("owner"),
				"manifest.json",
				manifest,
				managed,
			),
		);
	return { state, save };
}

it.each([
	{ name: "NotFound" },
	{ cause: { $metadata: { httpStatusCode: 404 } } },
])("writes the first manifest on a missing object (%j)", async (error) => {
	const { state, save } = recording();
	state.readError = error;
	expect(await save(original)).toBe("saved");
	expect(state.stored).toBe(original);
});

it("never treats a failed read as an empty manifest", async () => {
	const { state, save } = recording();
	state.readError = { cause: { $metadata: { httpStatusCode: 503 } } };
	await expect(save(original)).rejects.toThrow();
	expect(state.writes).toBe(0);
	expect(state.source).toEqual({ type: "desktopSegments" });
});

it("lets a corrected upload retry a failed write", async () => {
	const { state, save } = recording();
	state.writeError = true;
	await expect(save(original)).rejects.toThrow();
	state.writeError = false;
	expect(await save(changed)).toBe("saved");
	expect(state.stored).toBe(changed);
});

it("recovers a reservation abandoned before the write", async () => {
	const { state, save } = recording({
		type: "desktopSegments",
		mobileManifestWrite: { id: "old", expiresAt: Date.now() - 1 },
	});
	expect(await save(changed)).toBe("saved");
	expect(state.stored).toBe(changed);
});

it("keeps the first playable manifest when its PUT response was lost", async () => {
	const { state, save } = recording();
	state.loseResponse = true;
	await expect(save(original)).rejects.toThrow();
	expect(await save(changed)).toBe("conflict");
	expect(await save(original)).toBe("saved");
	expect(state.writes).toBe(1);
});

it.each([
	["s3", true],
	["s3", false],
	["googleDrive", false],
] as const)(
	"serializes %s completions outside transactions (managed %s)",
	async (provider, managed) => {
		const { state, save } = recording(undefined, provider, managed);
		const writing = Promise.withResolvers<void>();
		const resume = Promise.withResolvers<void>();
		state.beforeWrite = () => {
			writing.resolve();
			return resume.promise;
		};
		const first = save(original);
		await Promise.race([writing.promise, first]);
		expect(await save(changed)).toBe("busy");
		expect(await save(original)).toBe("busy");
		resume.resolve();
		expect(await first).toBe("saved");
		expect(await save(changed)).toBe("conflict");
		expect(await save(original)).toBe("saved");
		expect(state.writes).toBe(1);
	},
);

it("protects an already playable manifest without a prior claim", async () => {
	const { state, save } = recording();
	state.stored = original;
	expect(await save(changed)).toBe("conflict");
	expect(await save(original)).toBe("saved");
	expect(state.writes).toBe(0);
});

it("accepts a published recording even when the requested manifest differs", async () => {
	const { state, save } = recording({ type: "desktopMP4" });
	state.stored = original;
	expect(await save(changed)).toBe("published");
	expect(state.writes).toBe(0);
});

it("checks publication again after reading a different manifest", async () => {
	const { state, save } = recording();
	state.stored = original;
	state.onRead = () => {
		state.source = { type: "desktopMP4" };
	};
	expect(await save(changed)).toBe("published");
	expect(state.source).toEqual({ type: "desktopMP4" });
	expect(state.writes).toBe(0);
});

it("never writes or clears a newer reservation after a slow read", async () => {
	const { state, save } = recording();
	const next = { id: "replacement", expiresAt: Date.now() + 60_000 };
	state.onRead = () => {
		state.source = { type: "desktopSegments", mobileManifestWrite: next };
	};
	expect(await save(original)).toBe("busy");
	expect(state.source).toEqual({
		type: "desktopSegments",
		mobileManifestWrite: next,
	});
	expect(state.writes).toBe(0);
});

it("skips a missing manifest if publication completes during the read", async () => {
	const { state, save } = recording();
	state.onRead = () => {
		state.source = { type: "desktopMP4" };
	};
	expect(await save(original)).toBe("published");
	expect(state.writes).toBe(0);
});

it("keeps lease activity out of incremental sync after a failed read", async () => {
	const { state, save } = recording();
	state.readError = { name: "SlowDown" };
	await expect(save(original)).rejects.toThrow();
	const column = new MySqlDialect().sqlToQuery(sql`${videos.updatedAt}`).sql;
	expect(state.timestamps).toEqual([column, column]);
});

it.each(["s3", "googleDrive"] as const)(
	"prevents late %s writes from replacing a different timeline after lease expiry",
	async (provider) => {
		const { state, save } = recording(undefined, provider, false);
		const started = Promise.withResolvers<void>();
		const resume = Promise.withResolvers<void>();
		state.beforeWrite = () => {
			started.resolve();
			return resume.promise;
		};
		const first = save(original);
		await Promise.race([started.promise, first]);
		state.beforeWrite = async () => {};
		if (
			state.source.type !== "desktopSegments" ||
			!state.source.mobileManifestWrite
		)
			throw new Error("expected a writer");
		state.source.mobileManifestWrite.expiresAt = 0;
		try {
			expect(await save(changed)).toBe("conflict");
			expect(await save(original)).toBe("saved");
		} finally {
			resume.resolve();
			await first;
		}
		expect(state.stored).toBe(original);
	},
);

it("lets a corrected manifest retry after Drive rejects the upload session", async () => {
	const { state, save } = recording(undefined, "googleDrive", false);
	state.sessionRejected = true;
	await expect(save(original)).rejects.toThrow();
	expect(state.source).toEqual({ type: "desktopSegments" });
	state.sessionRejected = false;
	expect(await save(changed)).toBe("saved");
	expect(state.stored).toBe(changed);
});

it("keeps an earlier ambiguous Drive write pinned if retry setup fails", async () => {
	const { state, save } = recording(undefined, "googleDrive", false);
	state.writeError = true;
	await expect(save(original)).rejects.toThrow();
	state.writeError = false;
	state.sessionRejected = true;
	await expect(save(original)).rejects.toThrow();
	state.sessionRejected = false;
	expect(await save(changed)).toBe("conflict");
	expect(await save(original)).toBe("saved");
});

it("only retries the same timeline after an ambiguous fallback failure", async () => {
	const { state, save } = recording();
	state.conditionalError = new S3Error({
		cause: {
			name: "NotImplemented",
			Header: "If-None-Match",
			$metadata: { httpStatusCode: 501 },
		},
	});
	state.writeError = true;
	await expect(save(original)).rejects.toThrow();
	expect(state.writes).toBe(2);
	state.writeError = false;
	expect(await save(changed)).toBe("conflict");
	expect(await save(original)).toBe("saved");
	expect(state.stored).toBe(original);
});

it.each([
	...[403, 409, 412, 503].map((httpStatusCode) => ({
		$metadata: { httpStatusCode },
	})),
	{
		name: "NotImplemented",
		Header: "Content-MD5",
		$metadata: { httpStatusCode: 501 },
	},
])(
	"never downgrades conditional writes on other errors (%j)",
	async (error) => {
		const { state, save } = recording();
		state.conditionalError = new S3Error({ cause: error });
		await expect(save(original)).rejects.toThrow();
		expect(state.writes).toBe(1);
		expect(state.stored).toBeUndefined();
	},
);

it("writes and reuses the first manifest on a default bucket without conditional PUT", async () => {
	const { state, save } = recording();
	state.conditionalError = new S3Error({
		cause: { Code: "NotImplemented", $metadata: { httpStatusCode: 501 } },
	});
	expect(await save(original)).toBe("saved");
	expect(state.stored).toBe(original);
	expect(await save(original)).toBe("saved");
	expect(await save(changed)).toBe("conflict");
	expect(state.writes).toBe(2);
});
