import { describe, expect, it } from "vitest";
import {
	normalizedPlaybackRate,
	qualityLevelsFor,
	rateAdjustedHlsConfig,
	stallRecoveryAction,
	toHlsLevel,
} from "@/app/s/[videoId]/_components/hls-playback";

describe("rateAdjustedHlsConfig", () => {
	it("uses conservative one-speed buffers and bandwidth margins", () => {
		expect(rateAdjustedHlsConfig(1)).toEqual({
			abrBandWidthFactor: 0.8,
			abrBandWidthUpFactor: 0.65,
			maxBufferLength: 30,
			maxMaxBufferLength: 60,
			maxBufferSize: 60_000_000,
			maxStarvationDelay: 2,
			maxLoadingDelay: 2,
		});
	});

	it("scales buffers and safety margins for accelerated playback", () => {
		const config = rateAdjustedHlsConfig(2);
		expect(config.abrBandWidthFactor).toBeCloseTo(0.4);
		expect(config.abrBandWidthUpFactor).toBeCloseTo(0.325);
		expect(config.maxBufferLength).toBe(60);
		expect(config.maxMaxBufferLength).toBe(120);
		expect(config.maxBufferSize).toBe(120_000_000);
	});

	it("treats reduced or invalid playback rates as one-speed playback", () => {
		expect(normalizedPlaybackRate(0.75)).toBe(1);
		expect(normalizedPlaybackRate(Number.NaN)).toBe(1);
		expect(rateAdjustedHlsConfig(0.5)).toEqual(rateAdjustedHlsConfig(1));
	});

	it("caps byte buffering at twice the one-speed size", () => {
		expect(rateAdjustedHlsConfig(3).maxBufferSize).toBe(120_000_000);
		expect(rateAdjustedHlsConfig(3).maxBufferLength).toBe(90);
	});
});

describe("stallRecoveryAction", () => {
	const stalled = {
		levelCount: 3,
		autoLevelEnabled: true,
		currentLevel: 2,
		playbackRate: 1,
	};

	it("leaves single-rung or manually selected playback alone", () => {
		expect(
			stallRecoveryAction({ ...stalled, levelCount: 1, forwardBuffer: 0 }),
		).toBe(null);
		expect(
			stallRecoveryAction({
				...stalled,
				autoLevelEnabled: false,
				forwardBuffer: 0,
			}),
		).toBe(null);
		expect(
			stallRecoveryAction({ ...stalled, currentLevel: 0, forwardBuffer: 0 }),
		).toBe(null);
	});

	it("downshifts at the next segment while enough media is buffered", () => {
		expect(stallRecoveryAction({ ...stalled, forwardBuffer: 2 })).toBe("next");
	});

	it("flushes to the lowest rung when the buffer cannot cover the stall", () => {
		expect(stallRecoveryAction({ ...stalled, forwardBuffer: 1 })).toBe(
			"immediate",
		);
	});

	it("scales the urgent buffer threshold with playback rate", () => {
		expect(
			stallRecoveryAction({ ...stalled, playbackRate: 2, forwardBuffer: 2.5 }),
		).toBe("immediate");
		expect(
			stallRecoveryAction({ ...stalled, playbackRate: 2, forwardBuffer: 3.5 }),
		).toBe("next");
	});
});

describe("quality levels", () => {
	const levels = [
		{ index: 2, label: "1080p", width: 1920, height: 1080, bitrate: 5_000_000 },
		{ index: 0, label: "720p", width: 1280, height: 720, bitrate: 2_000_000 },
	];

	it("maps the auto pick to hls.js's automatic level", () => {
		expect(toHlsLevel("auto")).toBe(-1);
		expect(toHlsLevel(2)).toBe(2);
	});

	it("marks the rung being played by its label", () => {
		expect(qualityLevelsFor(levels, "720p")).toEqual([
			{
				id: 2,
				label: "1080p",
				width: 1920,
				height: 1080,
				bitrate: 5_000_000,
				active: false,
			},
			{
				id: 0,
				label: "720p",
				width: 1280,
				height: 720,
				bitrate: 2_000_000,
				active: true,
			},
		]);
		expect(qualityLevelsFor(levels, null).some((level) => level.active)).toBe(
			false,
		);
	});
});
