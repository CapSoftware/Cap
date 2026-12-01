export function shareLinkShowsProject(status: {
	state: string;
	current?: boolean;
}) {
	return status.current === true && status.state === "ready";
}

// Before the first playable segment a farm save falls back to the browser
// after 90 s without progress. Once viewers can watch it, it gets longer,
// past the farm's own stall limit, so the browser only takes over a render
// the farm has stopped reporting on.
export const FARM_STALL_MS = 90_000;
export const FARM_PLAYABLE_STALL_MS = 12 * 60_000;

export type FarmSaveWatch = { progress: number; progressAt: number };

export function watchFarmSave(
	watch: FarmSaveWatch,
	next: { state: string; progress: number; playable: boolean },
	now: number,
): { watch: FarmSaveWatch; stalled: boolean } {
	const advanced =
		next.progress > watch.progress
			? { progress: next.progress, progressAt: now }
			: watch;
	const limit = next.playable ? FARM_PLAYABLE_STALL_MS : FARM_STALL_MS;
	return {
		watch: advanced,
		stalled: next.state === "rendering" && now - advanced.progressAt > limit,
	};
}
