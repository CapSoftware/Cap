import type { videos } from "@cap/database/schema";
import type { DbClient } from "@cap/web-backend";
import { StorageError, User, Video } from "@cap/web-domain";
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
		loseResponse: false,
		writes: 0,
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
			set: (values: { source: Source }) => ({
				where: () => {
					state.source = values.source;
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
				expect(fields?.ifNoneMatch).toBe(
					provider === "s3" && managed ? "*" : undefined,
				);
				state.writes++;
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
