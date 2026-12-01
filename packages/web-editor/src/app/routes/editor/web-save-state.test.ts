import { describe, expect, it } from "vitest";
import {
	FARM_PLAYABLE_STALL_MS,
	FARM_STALL_MS,
	shareLinkShowsProject,
	watchFarmSave,
} from "./web-save-state";

describe("shareLinkShowsProject", () => {
	it("treats a published render of the stored project as saved", () => {
		expect(shareLinkShowsProject({ state: "ready", current: true })).toBe(true);
	});

	it("keeps Save on when no render of the project is published", () => {
		expect(shareLinkShowsProject({ state: "idle", current: false })).toBe(
			false,
		);
		expect(shareLinkShowsProject({ state: "error", current: false })).toBe(
			false,
		);
		expect(shareLinkShowsProject({ state: "rendering", current: true })).toBe(
			false,
		);
		expect(shareLinkShowsProject({ state: "ready", current: false })).toBe(
			false,
		);
	});
});

describe("watchFarmSave", () => {
	const start = { progress: 0.4, progressAt: 0 };

	it("restarts the wait when the render makes progress", () => {
		const { watch, stalled } = watchFarmSave(
			start,
			{ state: "rendering", progress: 0.5, playable: true },
			FARM_PLAYABLE_STALL_MS + 1,
		);
		expect(watch).toEqual({
			progress: 0.5,
			progressAt: FARM_PLAYABLE_STALL_MS + 1,
		});
		expect(stalled).toBe(false);
	});

	it("falls back after the short wait before anything is playable", () => {
		const next = { state: "rendering", progress: 0.4, playable: false };
		expect(watchFarmSave(start, next, FARM_STALL_MS).stalled).toBe(false);
		expect(watchFarmSave(start, next, FARM_STALL_MS + 1).stalled).toBe(true);
	});

	it("still falls back when a playable render stops making progress", () => {
		const next = { state: "rendering", progress: 0.4, playable: true };
		expect(watchFarmSave(start, next, FARM_STALL_MS + 1).stalled).toBe(false);
		expect(watchFarmSave(start, next, FARM_PLAYABLE_STALL_MS + 1).stalled).toBe(
			true,
		);
	});

	it("never reports a finished save as stalled", () => {
		const next = { state: "ready", progress: 1, playable: true };
		expect(watchFarmSave(start, next, FARM_PLAYABLE_STALL_MS * 2).stalled).toBe(
			false,
		);
	});
});
