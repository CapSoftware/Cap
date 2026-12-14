// @vitest-environment jsdom

import { act, createElement, createRef, type ReactNode, type Ref } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { UploadProgress } from "@/app/s/[videoId]/_components/upload-progress";

const mocks = vi.hoisted(() => ({
	progress: null as UploadProgress | null,
	status: 204,
	handlers: new Map<string, (...args: unknown[]) => void>(),
	pause: vi.fn(),
	stopLoad: vi.fn(),
	refresh: vi.fn(),
	router: { refresh: (): void => mocks.refresh() },
	loadSource: vi.fn(),
	hlsConfig: {} as Record<string, unknown>,
	hlsSupported: true,
	startLoad: vi.fn(),
	instances: [] as unknown[],
	recoverMediaError: vi.fn(),
	swapAudioCodec: vi.fn(),
}));

vi.mock("next/navigation", () => ({
	useRouter: () => mocks.router,
}));
vi.mock("@tanstack/react-query", () => ({
	useQueryClient: () => ({ invalidateQueries: vi.fn() }),
}));
vi.mock("@/actions/video/retry-processing", () => ({
	retryVideoProcessing: vi.fn(),
}));
vi.mock("@/app/utils/analytics", () => ({ trackEvent: vi.fn() }));
vi.mock("@/app/s/[videoId]/_components/caption-tracks", () => ({
	bindCaptionTrackCueText: () => () => {},
}));
vi.mock("@/app/s/[videoId]/_components/VideoPreviewGif", () => ({
	VideoPreviewGif: () => null,
}));
vi.mock("@cap/ui", () => ({ LogoSpinner: () => null }));
vi.mock("@cap/utils", () => ({
	getProgressCircleConfig: () => ({ circumference: 50 }),
	calculateStrokeDashoffset: () => 0,
}));
vi.mock("next/dynamic", async () => {
	const { useEffect } = await import("react");
	return {
		default:
			() =>
			({
				onChange,
			}: {
				onChange: (progress: UploadProgress | null) => void;
			}) => {
				const progress = mocks.progress;
				useEffect(() => onChange(progress), [onChange, progress]);
				return null;
			},
	};
});
vi.mock("motion/react", async () => {
	const { createElement } = await import("react");
	return {
		AnimatePresence: ({ children }: { children: ReactNode }) => children,
		motion: {
			div: ({
				children,
				className,
			}: {
				children?: ReactNode;
				className?: string;
			}) => createElement("div", { className }, children),
		},
	};
});
vi.mock("hls.js", () => ({
	default: class {
		static isSupported = () => mocks.hlsSupported;
		static Events = {
			ERROR: "error",
			MANIFEST_LOADED: "manifestLoaded",
			MANIFEST_PARSED: "manifestParsed",
			FRAG_LOADED: "fragLoaded",
			FRAG_BUFFERED: "fragBuffered",
			LEVEL_SWITCHED: "levelSwitched",
			LEVEL_UPDATED: "levelUpdated",
			MEDIA_ATTACHING: "mediaAttaching",
		};
		static ErrorTypes = { NETWORK_ERROR: "network", MEDIA_ERROR: "media" };
		static ErrorDetails = {
			FRAG_LOAD_ERROR: "fragLoadError",
			KEY_LOAD_ERROR: "keyLoadError",
			BUFFER_STALLED_ERROR: "bufferStalledError",
			FRAG_LOAD_TIMEOUT: "fragLoadTimeOut",
			FRAG_PARSING_ERROR: "fragParsingError",
			BUFFER_ADD_CODEC_ERROR: "bufferAddCodecError",
			BUFFER_APPEND_ERROR: "bufferAppendError",
		};
		config: Record<string, unknown>;
		levels: { bitrate: number; width: number; height: number }[] = [];
		autoLevelEnabled = true;
		autoLevelCapping = -1;
		bandwidthEstimate = 5_000_000;
		private manualLevel = 0;
		get currentLevel() {
			return this.manualLevel;
		}
		set currentLevel(level: number) {
			this.manualLevel = level;
			this.loadLevel = level;
		}
		nextLevel = -1;
		nextAutoLevel = -1;
		loadLevel = -1;
		mainForwardBufferInfo = { len: 10 };
		constructor(config: Record<string, unknown>) {
			mocks.hlsConfig = config;
			this.config = config;
			mocks.instances.push(this);
		}
		loadSource = mocks.loadSource;
		attachMedia() {}
		startLoad = mocks.startLoad;
		stopLoad = mocks.stopLoad;
		recoverMediaError = mocks.recoverMediaError;
		swapAudioCodec = mocks.swapAudioCodec;
		destroy() {}
		on(event: string, callback: (...args: unknown[]) => void) {
			mocks.handlers.set(event, callback);
		}
		off(event: string) {
			mocks.handlers.delete(event);
		}
	},
}));
vi.mock("@/app/s/[videoId]/_components/video/media-player", async () => {
	const { createElement, forwardRef } = await import("react");
	const wrapper = ({ children }: { children?: ReactNode }) =>
		createElement("div", null, children);
	const empty = () => null;
	return {
		MediaPlayer: wrapper,
		MediaPlayerControls: wrapper,
		MediaPlayerVideo: forwardRef(
			({ children }: { children?: ReactNode }, ref: Ref<HTMLVideoElement>) =>
				createElement("video", { ref }, children),
		),
		MediaPlayerPlaybackSpeedDial: () =>
			createElement("button", null, "Ready to play"),
		MediaPlayerCaptions: empty,
		MediaPlayerControlsOverlay: empty,
		MediaPlayerError: empty,
		MediaPlayerFullscreen: empty,
		MediaPlayerLoading: empty,
		MediaPlayerPiP: empty,
		MediaPlayerPlay: empty,
		MediaPlayerSeek: empty,
		MediaPlayerSeekBackward: empty,
		MediaPlayerSeekForward: empty,
		MediaPlayerSettings: empty,
		MediaPlayerTime: empty,
		MediaPlayerVolume: empty,
		MediaPlayerVolumeIndicator: empty,
	};
});

import {
	HLSVideoPlayer,
	type HlsQuality,
} from "@/app/s/[videoId]/_components/HLSVideoPlayer";
import { displayedMediaTime } from "@/app/s/[videoId]/_components/media-source-refresh";

describe("Instant player readiness and failure UX", () => {
	let container: HTMLDivElement;
	let root: ReturnType<typeof createRoot>;
	let videoRef: ReturnType<typeof createRef<HTMLVideoElement>>;
	beforeEach(() => {
		vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
		vi.stubGlobal(
			"fetch",
			vi.fn(async () => new Response(null, { status: mocks.status })),
		);
		vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(
			mocks.pause,
		);
		mocks.progress = {
			status: "processing",
			progress: 15,
			message: "Finishing",
			lastUpdated: new Date(),
		};
		mocks.status = 204;
		mocks.handlers.clear();
		mocks.loadSource.mockReset();
		mocks.hlsConfig = {};
		mocks.hlsSupported = true;
		mocks.startLoad.mockReset();
		mocks.instances = [];
		mocks.recoverMediaError.mockReset();
		mocks.swapAudioCodec.mockReset();
		vi.stubGlobal(
			"MediaSource",
			Object.assign(function MediaSource() {}, {
				isTypeSupported: () => true,
			}),
		);
		container = document.createElement("div");
		document.body.append(container);
		root = createRoot(container);
		videoRef = createRef<HTMLVideoElement>();
	});
	afterEach(async () => {
		await act(async () => root.unmount());
		container.remove();
		vi.unstubAllGlobals();
	});
	const render = () =>
		act(async () => {
			root.render(
				createElement(HLSVideoPlayer, {
					videoId: "recording" as Parameters<
						typeof HLSVideoPlayer
					>[0]["videoId"],
					videoSrc:
						"/api/playlist?videoId=recording&videoType=segments-master&requireComplete=1",
					videoRef,
					chaptersSrc: "",
					captionsSrc: "",
					isLiveSegments: true,
					hasActiveUpload: true,
					allowSegmentProbeDuringUpload: true,
				}),
			);
		});
	const decodeFrame = () =>
		act(async () => {
			videoRef.current?.dispatchEvent(new Event("loadeddata"));
		});

	it("waits for a decoded frame, not just a parsed playlist", async () => {
		await render();
		await act(async () =>
			mocks.handlers.get("manifestParsed")?.("manifestParsed", {
				levels: [{ bitrate: 2_000_000, width: 1280, height: 720 }],
			}),
		);
		expect(container.textContent).not.toContain("Ready to play");
		await decodeFrame();
		expect(container.textContent).toContain("Ready to play");
		expect(container.textContent).not.toContain("Processing");
	});

	it("shows an incomplete recording immediately without a playable silent fallback", async () => {
		mocks.status = 409;
		await render();
		expect(container.textContent).toContain("missing some video or audio");
		expect(container.textContent).not.toContain("Ready to play");
		expect(container.textContent).not.toContain("Retry Processing");
	});

	it("does not hide a source validation failure arriving after the first frame", async () => {
		await render();
		await decodeFrame();
		mocks.progress = {
			status: "error",
			errorMessage: "source-invalid: Audio is truncated",
			hasRawFallback: false,
			lastUpdated: new Date(),
		};
		await render();
		expect(container.textContent).toContain("missing some video or audio");
		expect(container.textContent).not.toContain("Ready to play");
		expect(mocks.pause).toHaveBeenCalled();
	});

	describe("expired segment URLs", () => {
		const videoSrc = "/api/playlist?videoId=recording&videoType=video";
		const failFragment = (sn: number, code = 403, fatal = false) =>
			act(async () =>
				mocks.handlers.get("error")?.("hlsError", {
					details: "fragLoadError",
					fatal,
					type: "network",
					frag: { type: "main", sn },
					response: { code },
				}),
			);
		const loadFragment = (sn: number | "initSegment", type = "main") =>
			act(async () =>
				mocks.handlers.get("fragLoaded")?.("fragLoaded", {
					frag: { type, sn },
				}),
			);
		const renderPlaying = async ({
			currentTime,
			playbackRate,
			paused = false,
		}: {
			currentTime: number;
			playbackRate: number;
			paused?: boolean;
		}) => {
			await act(async () => {
				root.render(
					createElement(HLSVideoPlayer, {
						videoId: "recording" as Parameters<
							typeof HLSVideoPlayer
						>[0]["videoId"],
						videoSrc,
						videoRef,
						chaptersSrc: "",
						captionsSrc: "",
					}),
				);
			});
			const video = videoRef.current as HTMLVideoElement;
			let isPaused = paused;
			Object.defineProperty(video, "paused", { get: () => isPaused });
			Object.defineProperty(video, "currentTime", {
				value: currentTime,
				writable: true,
			});
			video.playbackRate = playbackRate;
			const play = vi.fn(async () => {
				isPaused = false;
			});
			video.play = play;
			mocks.loadSource.mockClear();
			mocks.loadSource.mockImplementation(() => {
				isPaused = true;
				video.currentTime = 0;
				video.playbackRate = 1;
			});
			return { video, play };
		};

		it("resumes from the same position, speed and play state", async () => {
			const { video, play } = await renderPlaying({
				currentTime: 754.5,
				playbackRate: 1.5,
			});

			await failFragment(251);

			expect(mocks.loadSource).toHaveBeenCalledTimes(1);
			expect(mocks.loadSource).toHaveBeenCalledWith(videoSrc);
			await act(async () =>
				mocks.handlers.get("manifestParsed")?.("manifestParsed", {
					levels: [{ bitrate: 2_000_000, width: 1280, height: 720 }],
				}),
			);
			expect(mocks.startLoad).toHaveBeenCalledWith(754.5);
			expect(video.playbackRate).toBe(1.5);
			expect(play).toHaveBeenCalledTimes(1);
		});

		it("shows the viewer's time while hls.js rebuilds the media", async () => {
			const { video } = await renderPlaying({
				currentTime: 754.5,
				playbackRate: 1,
			});
			mocks.loadSource.mockImplementation(() => {
				mocks.handlers.get("mediaAttaching")?.();
				video.currentTime = 0;
			});

			await failFragment(251);

			expect(displayedMediaTime(video)).toBe(754.5);
			expect(mocks.handlers.has("mediaAttaching")).toBe(false);
		});

		it("lets the shown time go when hls.js keeps the media", async () => {
			const { video } = await renderPlaying({
				currentTime: 0,
				playbackRate: 1,
			});
			mocks.loadSource.mockImplementation(() => undefined);

			await failFragment(0);
			video.currentTime = 4;

			expect(displayedMediaTime(video)).toBe(4);
		});

		it("stays paused when the viewer had paused", async () => {
			const { play } = await renderPlaying({
				currentTime: 30,
				playbackRate: 1,
				paused: true,
			});

			await failFragment(10, 410);

			expect(mocks.loadSource).toHaveBeenCalledTimes(1);
			await act(async () =>
				mocks.handlers.get("manifestParsed")?.("manifestParsed", {
					levels: [{ bitrate: 2_000_000, width: 1280, height: 720 }],
				}),
			);
			expect(mocks.startLoad).toHaveBeenCalledWith(30);
			expect(play).not.toHaveBeenCalled();
		});

		it("does not reload again for a fragment fresh URLs cannot load", async () => {
			await renderPlaying({ currentTime: 12, playbackRate: 1 });

			await failFragment(4);
			await act(async () => mocks.handlers.get("manifestLoaded")?.());
			await failFragment(4);
			await act(async () => mocks.handlers.get("manifestLoaded")?.());
			await failFragment(4);

			expect(mocks.loadSource).toHaveBeenCalledTimes(1);
		});

		it("refreshes again when a later fragment expires", async () => {
			await renderPlaying({ currentTime: 12, playbackRate: 1 });

			await failFragment(4);
			await act(async () => mocks.handlers.get("manifestLoaded")?.());
			await failFragment(1200);

			expect(mocks.loadSource).toHaveBeenCalledTimes(2);
		});

		it("refreshes again when a recovered fragment expires later", async () => {
			await renderPlaying({ currentTime: 12, playbackRate: 1 });

			await failFragment(4);
			await loadFragment("initSegment");
			await failFragment(4);
			await loadFragment(4);
			await failFragment(4);

			expect(mocks.loadSource).toHaveBeenCalledTimes(2);
		});

		it("keeps the guard when only the audio fragment with that number loads", async () => {
			await renderPlaying({ currentTime: 12, playbackRate: 1 });

			await failFragment(4);
			await loadFragment(4, "audio");
			await failFragment(4);

			expect(mocks.loadSource).toHaveBeenCalledTimes(1);
		});

		it("reloads when hls.js reports the refused fragment as fatal", async () => {
			const { video, play } = await renderPlaying({
				currentTime: 300.25,
				playbackRate: 2,
			});

			await failFragment(100, 403, true);

			expect(mocks.loadSource).toHaveBeenCalledExactlyOnceWith(videoSrc);
			await act(async () =>
				mocks.handlers.get("manifestParsed")?.("manifestParsed", {
					levels: [{ bitrate: 2_000_000, width: 1280, height: 720 }],
				}),
			);
			expect(mocks.startLoad).toHaveBeenCalledWith(300.25);
			expect(video.playbackRate).toBe(2);
			expect(play).toHaveBeenCalledTimes(1);
			expect(mocks.startLoad).toHaveBeenCalledTimes(1);
			expect(container.textContent).not.toContain("Retry");
		});

		it("falls back to the network retries when a fatal fragment fails again", async () => {
			vi.useFakeTimers();
			try {
				await renderPlaying({ currentTime: 12, playbackRate: 1 });

				await failFragment(4, 403, true);
				await failFragment(4, 403, true);
				await act(async () => {
					vi.advanceTimersByTime(1000);
				});

				expect(mocks.loadSource).toHaveBeenCalledTimes(1);
				expect(mocks.startLoad).toHaveBeenCalledTimes(1);
			} finally {
				vi.useRealTimers();
			}
		});

		it("does not treat other fragment failures as expiry", async () => {
			await renderPlaying({ currentTime: 12, playbackRate: 1 });

			await failFragment(4, 404);

			expect(mocks.loadSource).not.toHaveBeenCalled();
		});
	});

	it.each([
		["none", "requireComplete=1"],
		["managed", "requireComplete=1"],
		["classic", "earlyPlayback=1"],
	])(
		"plays early only on MediaSource (available: %s)",
		async (available, expected) => {
			if (available !== "classic") vi.stubGlobal("MediaSource", undefined);
			if (available === "managed")
				vi.stubGlobal(
					"ManagedMediaSource",
					Object.assign(function ManagedMediaSource() {}, {
						isTypeSupported: () => true,
					}),
				);
			await act(async () => {
				root.render(
					createElement(HLSVideoPlayer, {
						videoId: "recording" as Parameters<
							typeof HLSVideoPlayer
						>[0]["videoId"],
						videoSrc:
							"/api/playlist?videoId=recording&videoType=segments-master&earlyPlayback=1",
						videoRef,
						chaptersSrc: "",
						captionsSrc: "",
						isLiveSegments: true,
						hasActiveUpload: true,
						allowSegmentProbeDuringUpload: true,
						earlyPlayback: true,
					}),
				);
			});
			const probe = String(vi.mocked(fetch).mock.calls[0]?.[0]);
			expect(probe).toContain("videoType=segments-status");
			expect(probe).toContain(expected);
		},
	);

	describe("playback tuning and quality control", () => {
		const ladder = [
			{
				bitrate: 800_000,
				width: 640,
				height: 360,
				uri: "360p.m3u8",
			},
			{
				bitrate: 2_000_000,
				width: 1280,
				height: 720,
				uri: "720p.m3u8",
			},
		];
		const instance = () =>
			mocks.instances[0] as {
				levels: typeof ladder;
				bandwidthEstimate: number;
				currentLevel: number;
				nextLevel: number;
				nextAutoLevel: number;
				loadLevel: number;
				mainForwardBufferInfo: { len: number };
			};
		const parseManifest = (levels = ladder) =>
			act(async () =>
				mocks.handlers.get("manifestParsed")?.("manifestParsed", { levels }),
			);
		const renderVod = (
			defaultPlaybackSpeed?: number,
			onQualityChange?: (quality: HlsQuality | null) => void,
		) =>
			act(async () => {
				root.render(
					createElement(HLSVideoPlayer, {
						videoId: "recording" as Parameters<
							typeof HLSVideoPlayer
						>[0]["videoId"],
						videoSrc: "/api/playlist?videoId=recording&videoType=video",
						videoRef,
						chaptersSrc: "",
						captionsSrc: "",
						defaultPlaybackSpeed,
						onQualityChange,
					}),
				);
			});
		const stall = (forwardBuffer: number) =>
			act(async () => {
				instance().mainForwardBufferInfo = { len: forwardBuffer };
				mocks.handlers.get("error")?.("hlsError", {
					details: "bufferStalledError",
					fatal: false,
					type: "network",
				});
			});

		it("uses conservative ABR startup settings and rescales them with playback rate", async () => {
			await renderVod(2);

			expect(mocks.hlsConfig).toMatchObject({
				autoStartLoad: false,
				capLevelToPlayerSize: true,
				abrEwmaDefaultEstimate: 1_200_000,
				abrEwmaDefaultEstimateMax: 1_200_000,
				startFragPrefetch: true,
				fragLoadingTimeOut: 10_000,
				maxBufferLength: 60,
				maxBufferSize: 120_000_000,
			});
			expect(mocks.hlsConfig.abrBandWidthFactor).toBeCloseTo(0.4);
			expect(mocks.hlsConfig.abrBandWidthUpFactor).toBeCloseTo(0.325);
			expect(mocks.hlsConfig).toHaveProperty("subtitleStreamController");

			const video = videoRef.current as HTMLVideoElement;
			video.playbackRate = 1.5;
			await act(async () => {
				video.dispatchEvent(new Event("ratechange"));
			});
			const config = (mocks.instances[0] as { config: Record<string, number> })
				.config;
			expect(config.abrBandWidthFactor).toBeCloseTo(0.8 / 1.5);
			expect(config.abrBandWidthUpFactor).toBeCloseTo(0.65 / 1.5);
			expect(config.maxBufferLength).toBe(45);
		});

		it("drops to the lowest rung on a starved buffer and returns to auto", async () => {
			await renderVod();
			instance().levels = ladder;
			instance().currentLevel = 1;
			instance().loadLevel = 1;

			await stall(1);

			expect(instance().nextAutoLevel).toBe(0);
			expect(instance().currentLevel).toBe(0);
			expect(instance().loadLevel).toBe(0);
			await act(async () =>
				mocks.handlers.get("fragBuffered")?.("fragBuffered", {
					frag: { type: "main", level: 0 },
				}),
			);
			expect(instance().loadLevel).toBe(-1);
		});

		it("holds auto quality down after repeated stalls at one rung", async () => {
			vi.useFakeTimers();
			try {
				await renderVod();
				instance().levels = ladder;
				instance().currentLevel = 1;

				await stall(2);
				await stall(2);

				const config = (
					mocks.instances[0] as { config: Record<string, number> }
				).config;
				expect(config.abrBandWidthFactor).toBeCloseTo(0.4);
				await act(async () => {
					vi.advanceTimersByTime(30_000);
				});
				expect(config.abrBandWidthFactor).toBeCloseTo(0.8);
			} finally {
				vi.useRealTimers();
			}
		});

		it("swaps the audio codec once while recovering a fatal audio media error", async () => {
			await renderVod();
			const audioError = {
				details: "bufferAppendError",
				fatal: true,
				type: "media",
				sourceBufferName: "audio",
			};
			await act(async () =>
				mocks.handlers.get("error")?.("hlsError", audioError),
			);
			expect(mocks.swapAudioCodec).toHaveBeenCalledOnce();
			expect(mocks.recoverMediaError).toHaveBeenCalledOnce();
		});

		it("publishes levels and applies quality picks through onQualityChange", async () => {
			const onQualityChange = vi.fn<(quality: HlsQuality | null) => void>();
			await renderVod(undefined, onQualityChange);
			instance().levels = ladder;
			instance().bandwidthEstimate = 10_000_000;
			await parseManifest();

			const latest = () => onQualityChange.mock.lastCall?.[0] ?? null;
			expect(latest()?.qualityLevels.map((level) => level.id)).toEqual([1, 0]);
			expect(latest()?.currentQualityLevel).toBe("auto");

			await act(async () => latest()?.onQualityLevelChange(1));
			expect(instance().currentLevel).toBe(1);
			expect(latest()?.currentQualityLevel).toBe(1);

			await act(async () => latest()?.onQualityLevelChange("auto"));
			expect(instance().nextLevel).toBe(-1);
			expect(latest()?.currentQualityLevel).toBe("auto");

			await act(async () =>
				mocks.handlers.get("levelSwitched")?.("levelSwitched", { level: 0 }),
			);
			expect(latest()?.qualityLevels.find((level) => level.active)?.label).toBe(
				"360p",
			);
		});

		it("keeps a manual pick when a stall downshift finishes", async () => {
			const onQualityChange = vi.fn<(quality: HlsQuality | null) => void>();
			await renderVod(undefined, onQualityChange);
			instance().levels = ladder;
			instance().currentLevel = 1;
			await parseManifest();

			await stall(0);
			expect(instance().currentLevel).toBe(0);
			instance().bandwidthEstimate = 0;
			await act(async () =>
				onQualityChange.mock.lastCall?.[0]?.onQualityLevelChange(1),
			);
			expect(instance().nextLevel).toBe(1);
			await act(async () =>
				mocks.handlers.get("fragBuffered")?.("fragBuffered", {
					frag: { type: "main", level: 0 },
				}),
			);
			expect(instance().loadLevel).not.toBe(-1);
		});

		it("keeps the viewer's pick when the playlist reloads for fresh URLs", async () => {
			const onQualityChange = vi.fn<(quality: HlsQuality | null) => void>();
			await renderVod(undefined, onQualityChange);
			instance().levels = ladder;
			await parseManifest();
			await act(async () =>
				onQualityChange.mock.lastCall?.[0]?.onQualityLevelChange(0),
			);

			await act(async () =>
				mocks.handlers.get("error")?.("hlsError", {
					details: "fragLoadError",
					fatal: false,
					type: "network",
					frag: { type: "main", sn: 4 },
					response: { code: 403 },
				}),
			);
			await parseManifest();

			expect(instance().loadLevel).toBe(0);
			expect(onQualityChange.mock.lastCall?.[0]?.currentQualityLevel).toBe(0);
		});

		it("offers no quality menu for a single rendition", async () => {
			const onQualityChange = vi.fn<(quality: HlsQuality | null) => void>();
			await renderVod(undefined, onQualityChange);
			await parseManifest(ladder.slice(1));
			expect(onQualityChange).toHaveBeenLastCalledWith(null);
		});
	});

	it("builds hls.js once across re-renders after mount", async () => {
		const renderVod = () =>
			act(async () => {
				root.render(
					createElement(HLSVideoPlayer, {
						videoId: "recording" as Parameters<
							typeof HLSVideoPlayer
						>[0]["videoId"],
						videoSrc: "/api/playlist?videoId=recording&videoType=video",
						videoRef,
						chaptersSrc: "",
						captionsSrc: "",
					}),
				);
			});
		await renderVod();
		await renderVod();
		expect(mocks.loadSource).toHaveBeenCalledTimes(1);
	});

	it("starts a finished segment recording without the status probe", async () => {
		const videoSrc =
			"/api/playlist?videoId=recording&videoType=segments-master&requireComplete=1";
		await act(async () => {
			root.render(
				createElement(HLSVideoPlayer, {
					videoId: "recording" as Parameters<
						typeof HLSVideoPlayer
					>[0]["videoId"],
					videoSrc,
					videoRef,
					chaptersSrc: "",
					captionsSrc: "",
					isLiveSegments: true,
					hasActiveUpload: false,
				}),
			);
		});

		expect(vi.mocked(fetch)).not.toHaveBeenCalled();
		expect(mocks.loadSource).toHaveBeenCalledWith(videoSrc);
	});

	it("keeps the status probe for a finished recording on the native player", async () => {
		vi.stubGlobal("MediaSource", undefined);
		await act(async () => {
			root.render(
				createElement(HLSVideoPlayer, {
					videoId: "recording" as Parameters<
						typeof HLSVideoPlayer
					>[0]["videoId"],
					videoSrc:
						"/api/playlist?videoId=recording&videoType=segments-master&requireComplete=1",
					videoRef,
					chaptersSrc: "",
					captionsSrc: "",
					isLiveSegments: true,
					hasActiveUpload: false,
				}),
			);
		});

		expect(String(vi.mocked(fetch).mock.calls[0]?.[0])).toContain(
			"videoType=segments-status",
		);
	});

	it("keeps a playable source available when only final processing fails", async () => {
		await render();
		await decodeFrame();
		mocks.progress = {
			status: "error",
			errorMessage: "workflow-dispatch-failed: worker unavailable",
			hasRawFallback: false,
			lastUpdated: new Date(),
		};
		await render();
		expect(container.textContent).toContain("Ready to play");
		expect(container.textContent).not.toContain("worker unavailable");
		expect(mocks.pause).not.toHaveBeenCalled();
	});

	describe("native HLS", () => {
		const videoSrc = "/api/playlist?videoId=recording&videoType=master";
		const MINUTE = 60 * 1000;

		const renderNative = async () => {
			mocks.hlsSupported = false;
			vi.spyOn(HTMLMediaElement.prototype, "canPlayType").mockReturnValue(
				"maybe",
			);
			vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(
				() => undefined,
			);
			await act(async () => {
				root.render(
					createElement(HLSVideoPlayer, {
						videoId: "recording" as Parameters<
							typeof HLSVideoPlayer
						>[0]["videoId"],
						videoSrc,
						videoRef,
						chaptersSrc: "",
						captionsSrc: "",
					}),
				);
			});
			const video = videoRef.current as HTMLVideoElement;
			const state = {
				currentTime: 0,
				paused: true,
				error: null as { code: number } | null,
			};
			const play = vi.fn(async () => {
				state.paused = false;
			});
			Object.defineProperties(video, {
				currentTime: {
					configurable: true,
					get: () => state.currentTime,
					set: (time: number) => {
						state.currentTime = time;
					},
				},
				duration: { configurable: true, get: () => 3600 },
				paused: { configurable: true, get: () => state.paused },
				ended: { configurable: true, get: () => false },
				error: { configurable: true, get: () => state.error },
				play: { configurable: true, value: play },
			});
			await act(async () => {
				video.dispatchEvent(new Event("loadeddata"));
			});
			return { video, state, play };
		};

		const fail = (
			video: HTMLVideoElement,
			state: { error: { code: number } | null },
			code = 2,
		) =>
			act(async () => {
				state.error = { code };
				video.dispatchEvent(new Event("error"));
			});

		it("loads the playlist again and resumes after its segment URLs expire", async () => {
			const now = vi.spyOn(Date, "now");
			const start = Date.UTC(2026, 10, 23, 12);
			now.mockReturnValue(start);
			try {
				const { video, state, play } = await renderNative();
				expect(video.getAttribute("src")).toBe(videoSrc);
				state.currentTime = 905;
				state.paused = false;
				video.playbackRate = 1.25;
				now.mockReturnValue(start + 13 * 60 * MINUTE);

				await fail(video, state);

				expect(video.getAttribute("src")).toBe(`${videoSrc}&_r=1`);
				expect(container.textContent).not.toContain("Retry");
				await act(async () => {
					state.currentTime = 0;
					state.paused = true;
					state.error = null;
					video.playbackRate = 1;
					video.dispatchEvent(new Event("loadedmetadata"));
				});
				expect(state.currentTime).toBe(905);
				await act(async () => {
					video.dispatchEvent(new Event("seeked"));
				});
				expect(video.playbackRate).toBe(1.25);
				expect(play).toHaveBeenCalledOnce();
			} finally {
				now.mockRestore();
			}
		});

		it("leaves an early failure to the normal error handling", async () => {
			const { video, state } = await renderNative();

			await fail(video, state);

			expect(video.getAttribute("src")).toBe(videoSrc);
		});

		it("does not reload again until the reloaded playlist has played", async () => {
			const now = vi.spyOn(Date, "now");
			const start = Date.UTC(2026, 10, 23, 12);
			now.mockReturnValue(start);
			try {
				const { video, state } = await renderNative();
				now.mockReturnValue(start + 13 * 60 * MINUTE);
				await fail(video, state);
				expect(video.getAttribute("src")).toBe(`${videoSrc}&_r=1`);

				now.mockReturnValue(start + 26 * 60 * MINUTE);
				await fail(video, state);
				expect(video.getAttribute("src")).toBe(`${videoSrc}&_r=1`);
			} finally {
				now.mockRestore();
			}
		});
	});
});
