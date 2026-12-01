import { describe, expect, it } from "vitest";
import { type ClipTransition, clipTimelineOffsets } from "./clip-transitions";
import { splitClipAtTime } from "./timeline-utils";

function timeline() {
	return {
		segments: [
			{ timescale: 1, start: 0, end: 4.4833333333333316 },
			{ timescale: 1, start: 9.46666666666669, end: 10.36666666666669 },
			{ timescale: 1, start: 10.36666666666669, end: 10.383333333333358 },
			{ timescale: 1, start: 10.383333333333358, end: 16.531666666666666 },
		],
		transitions: [] as ClipTransition[],
	};
}

describe("splitting a clip", () => {
	it("splits a clip in two at the playhead", () => {
		const project = timeline();
		expect(splitClipAtTime(project, 6)).toBe(true);
		expect(project.segments).toHaveLength(5);
		expect(project.segments[3]?.start).toBe(10.383333333333358);
		expect(project.segments[3]?.end).toBeCloseTo(10.983333333333, 9);
		expect(project.segments[4]?.start).toBe(project.segments[3]?.end);
		expect(project.segments[4]?.end).toBe(16.531666666666666);
	});

	it("never leaves an empty clip when the playhead sits on an existing cut", () => {
		const project = timeline();
		const offsets = clipTimelineOffsets(project.segments, []);
		for (const index of [1, 2, 3]) {
			for (const nudge of [0, 1e-15, 2e-15, 4e-15, -1e-15]) {
				splitClipAtTime(project, offsets[index] + nudge);
			}
		}
		for (const segment of project.segments) {
			expect(segment.end).toBeGreaterThan(segment.start);
		}
	});
});
