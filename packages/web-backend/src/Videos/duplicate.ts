import { type Cause, Deferred, Duration, Effect, Exit, Fiber } from "effect";
import {
	getPublishedRecordingCopyKeys,
	isInternalRecordingKey,
} from "../Storage/recording-output.ts";

export const VIDEO_DUPLICATE_S3_CONCURRENCY = 20;
// Drive creates shared folders via a per-folder reservation lock whose wait window is shorter
// than Drive's own rate-limit backoff; keep Drive copies serial so competing workers cannot time out.
export const VIDEO_DUPLICATE_DRIVE_CONCURRENCY = 1;
export const VIDEO_DUPLICATE_DELETE_BATCH_SIZE = 1000;
export const VIDEO_DUPLICATE_S3_DELETE_CONCURRENCY = 4;
export const VIDEO_DUPLICATE_SIBLING_DRAIN_TIMEOUT_MS = 15_000;
export const VIDEO_DUPLICATE_STALLED_COPY_TIMEOUT = "120 seconds";
// S3 can finish a copy after the client gave up on it.
export const VIDEO_DUPLICATE_SETTLE_DELAY_MS = 60_000;

export function getVideoDuplicateConcurrency(provider?: string): number {
	return provider === "googleDrive"
		? VIDEO_DUPLICATE_DRIVE_CONCURRENCY
		: VIDEO_DUPLICATE_S3_CONCURRENCY;
}

export type BoundedFailFastOptions<A, R> = {
	drainTimeoutMs?: number;
	onLateSettlement?: (item: A) => Effect.Effect<void, never, R>;
};

export function forEachBoundedFailFast<A, E, R>(
	items: ReadonlyArray<A>,
	concurrency: number,
	fn: (item: A) => Effect.Effect<void, E, R>,
	options?: BoundedFailFastOptions<A, R>,
): Effect.Effect<void, E, R> {
	if (items.length === 0) return Effect.void;
	const workerCount = Math.min(
		Math.max(1, Math.floor(concurrency)),
		items.length,
	);
	if (workerCount === 1) {
		return Effect.forEach(items, fn, { concurrency: 1, discard: true });
	}
	const drainTimeoutMs =
		options?.drainTimeoutMs ?? VIDEO_DUPLICATE_SIBLING_DRAIN_TIMEOUT_MS;
	const onLateSettlement = options?.onLateSettlement;
	// Wait briefly for in-flight sibling writes to settle before rollback deletes keys so normal
	// CopyObject calls finish before DeleteObjects; if a sibling stalls or the caller cancels,
	// stop waiting at the grace deadline and schedule follow-up cleanup once it finally settles.
	return Effect.uninterruptibleMask((restore) =>
		Effect.gen(function* () {
			const workers: Array<Fiber.RuntimeFiber<void, never>> = [];
			type InFlightEntry = {
				item: A;
				fiber: Fiber.RuntimeFiber<Exit.Exit<void, E>, never>;
			};
			const inFlight = new Set<InFlightEntry>();
			const firstFailure = yield* Deferred.make<Cause.Cause<E>>();
			let nextIndex = 0;
			let stopped = false;
			let failure: Cause.Cause<E> | undefined;

			const scheduleLateCleanup = (entry: InFlightEntry) =>
				Effect.forkDaemon(
					Effect.gen(function* () {
						yield* Fiber.interrupt(entry.fiber);
						if (onLateSettlement) {
							yield* onLateSettlement(entry.item).pipe(Effect.ignore);
						}
					}),
				).pipe(Effect.asVoid);

			const drainInFlight = (waitForGrace: boolean) =>
				Effect.gen(function* () {
					stopped = true;
					const pending = Array.from(inFlight);
					if (pending.length === 0) return;
					if (waitForGrace && drainTimeoutMs > 0) {
						// Interruptible, or the timeout would itself wait for a sibling that
						// never settles. Cleanup is still scheduled if the caller cancels.
						yield* Effect.interruptible(
							Effect.forEach(pending, ({ fiber }) => Fiber.await(fiber), {
								concurrency: "unbounded",
								discard: true,
							}).pipe(Effect.timeoutOption(Duration.millis(drainTimeoutMs))),
						).pipe(Effect.exit);
					}
					for (const entry of Array.from(inFlight)) {
						yield* scheduleLateCleanup(entry);
					}
				});

			const runWorker = Effect.gen(function* () {
				while (!stopped && nextIndex < items.length) {
					const index = nextIndex++;
					const item = items[index];
					if (item === undefined) return;
					let entry!: InFlightEntry;
					const taskFiber = yield* Effect.forkDaemon(
						restore(Effect.exit(fn(item))).pipe(
							Effect.ensuring(
								Effect.sync(() => {
									inFlight.delete(entry);
								}),
							),
						),
					);
					entry = { item, fiber: taskFiber };
					inFlight.add(entry);
					const exit = yield* Fiber.join(taskFiber);
					if (Exit.isFailure(exit)) {
						if (!failure) {
							failure = exit.cause;
						}
						stopped = true;
						yield* Deferred.succeed(firstFailure, exit.cause);
						return;
					}
				}
			});

			for (let index = 0; index < workerCount; index++) {
				if (stopped) break;
				workers.push(yield* Effect.fork(restore(runWorker)));
			}

			const outcome = yield* restore(
				Effect.raceFirst(
					Effect.forEach(workers, Fiber.await, {
						concurrency: "unbounded",
						discard: true,
					}).pipe(Effect.as(null as Cause.Cause<E> | null)),
					Deferred.await(firstFailure),
				),
			).pipe(
				Effect.onInterrupt(() =>
					Effect.gen(function* () {
						stopped = true;
						yield* Fiber.interruptAll(workers);
						yield* drainInFlight(false);
					}),
				),
			);

			const failureCause = outcome ?? failure;

			if (failureCause) {
				stopped = true;
				yield* Fiber.interruptAll(workers);
				yield* drainInFlight(true);
				return yield* Effect.failCause(failureCause);
			}
		}),
	);
}

/**
 * Deletes the destination again once storage has had time to finish a write
 * that failed, timed out or was cancelled on our side.
 */
export const cleanupUncertainCopy =
	<R2>(
		cleanup: Effect.Effect<void, never, R2>,
		settleDelayMs = VIDEO_DUPLICATE_SETTLE_DELAY_MS,
	) =>
	<A, E, R>(copy: Effect.Effect<A, E, R>): Effect.Effect<A, E, R | R2> =>
		copy.pipe(
			Effect.onError(() =>
				Effect.sleep(Duration.millis(settleDelayMs)).pipe(
					Effect.zipRight(cleanup),
					Effect.interruptible,
					Effect.forkDaemon,
				),
			),
		);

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
