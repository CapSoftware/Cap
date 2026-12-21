import { type Cause, Effect, Exit, Fiber, type FiberId } from "effect";
import {
	getPublishedRecordingCopyKeys,
	isInternalRecordingKey,
} from "../Storage/recording-output.ts";

export const VIDEO_DUPLICATE_S3_CONCURRENCY = 20;
export const VIDEO_DUPLICATE_DRIVE_CONCURRENCY = 4;
export const VIDEO_DUPLICATE_DELETE_BATCH_SIZE = 1000;
export const VIDEO_DUPLICATE_S3_DELETE_CONCURRENCY = 4;

export function getVideoDuplicateConcurrency(provider?: string): number {
	return provider === "googleDrive"
		? VIDEO_DUPLICATE_DRIVE_CONCURRENCY
		: VIDEO_DUPLICATE_S3_CONCURRENCY;
}

export function forEachBoundedFailFast<A, E, R>(
	items: ReadonlyArray<A>,
	concurrency: number,
	fn: (item: A) => Effect.Effect<void, E, R>,
): Effect.Effect<void, E, R> {
	if (items.length === 0) return Effect.void;
	const workerCount = Math.min(
		Math.max(1, Math.floor(concurrency)),
		items.length,
	);
	if (workerCount === 1) {
		return Effect.forEach(items, fn, { concurrency: 1, discard: true });
	}
	// Effect.forEach with concurrency interrupts sibling fibers without waiting for
	// uninterruptible S3 writes to settle, which could let a late CopyObject land after
	// rollback DeleteObjects. Drain every forked worker before failing or returning.
	return Effect.uninterruptibleMask((restore) =>
		Effect.gen(function* () {
			const workers: Array<Fiber.RuntimeFiber<void, never>> = [];
			let nextIndex = 0;
			let failure: Cause.Cause<E> | undefined;
			const interruptSiblings = (self: FiberId.FiberId) =>
				Effect.forEach(
					workers,
					(worker) =>
						worker.id() === self ? Effect.void : Fiber.interruptFork(worker),
					{ discard: true },
				);
			const runWorker = Effect.gen(function* () {
				const self = yield* Effect.fiberId;
				while (!failure && nextIndex < items.length) {
					const index = nextIndex++;
					const item = items[index];
					if (item === undefined) return;
					const exit = yield* Effect.exit(fn(item));
					if (Exit.isFailure(exit)) {
						if (!failure) {
							failure = exit.cause;
							yield* interruptSiblings(self);
						}
						return;
					}
				}
			});
			for (let index = 0; index < workerCount; index++) {
				if (failure) break;
				workers.push(yield* Effect.fork(restore(runWorker)));
			}
			if (failure) {
				yield* Fiber.interruptAll(workers);
			} else {
				yield* restore(
					Effect.forEach(workers, Fiber.await, {
						concurrency: "unbounded",
						discard: true,
					}),
				).pipe(Effect.onInterrupt(() => Fiber.interruptAll(workers)));
			}
			if (failure) {
				return yield* Effect.failCause(failure);
			}
		}),
	);
}

type DuplicatedVideo = Parameters<typeof getPublishedRecordingCopyKeys>[0];

export function planVideoDuplicate<V extends DuplicatedVideo>(video: V) {
	const prefix = `${video.ownerId}/${video.id}/`;
	const publishedKeys = getPublishedRecordingCopyKeys(video);
	const published = publishedKeys.length > 0;
	const source: V["source"] | { type: "webMP4" | "desktopMP4" } = published
		? { type: video.source.type === "webMP4" ? "webMP4" : "desktopMP4" }
		: video.source;
	return {
		publishedKeys,
		copiesListedKey: (key: string) =>
			!key.includes("/comments/") &&
			!isInternalRecordingKey(key) &&
			!publishedKeys.includes(key) &&
			!(published && key.startsWith(`${prefix}segments/`)),
		source,
	};
}

export function getDuplicateVideoMetadata<M extends Record<string, unknown>>(
	metadata: M,
): M {
	const copied = { ...metadata };
	delete copied.desktopRecordingUpload;
	delete copied.customCreatedAt;
	return copied;
}
