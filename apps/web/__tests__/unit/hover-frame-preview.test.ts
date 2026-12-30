import { afterEach, describe, expect, it, vi } from "vitest";
import {
	createHoverFramePreview,
	HOVER_PREVIEW_BUCKET_SECONDS,
} from "@/app/s/[videoId]/_components/hover-frame-preview";

type Listener = () => void;

function fakeVideo() {
	const listeners = new Map<string, Set<Listener>>();
	const seeks: number[] = [];
	let currentTime = 0;
	const video = {
		readyState: 1,
		crossOrigin: null as string | null,
		muted: false,
		playsInline: false,
		preload: "",
		src: "",
		load: vi.fn(),
		removeAttribute(name: string) {
			if (name === "src") video.src = "";
		},
		get currentTime() {
			return currentTime;
		},
		set currentTime(value: number) {
			currentTime = value;
			seeks.push(value);
		},
		seeks,
		addEventListener(type: string, listener: Listener) {
			listeners.set(type, (listeners.get(type) ?? new Set()).add(listener));
		},
		removeEventListener(type: string, listener: Listener) {
			listeners.get(type)?.delete(listener);
		},
		emit(type: string) {
			for (const listener of [...(listeners.get(type) ?? [])]) listener();
		},
	};
	return video as unknown as HTMLVideoElement & {
		seeks: number[];
		load: ReturnType<typeof vi.fn>;
		emit(type: string): void;
	};
}

function setup(
	capture = (element: HTMLVideoElement) => `frame@${element.currentTime}`,
) {
	const video = fakeVideo();
	let ready: () => void = () => {};
	const preview = createHoverFramePreview({
		source: () => "blob:recording",
		createVideo: () => video,
		capture,
		onReady: () => ready(),
	});
	const nextReady = () =>
		new Promise<void>((resolve) => {
			ready = resolve;
		});
	return { video, preview, nextReady };
}

afterEach(() => {
	vi.useRealTimers();
});

describe("the seek bar's hover preview", () => {
	it("captures at the hovered time, on its own cross-origin video", async () => {
		const { video, preview, nextReady } = setup();

		expect(preview.frameAt(600)).toBeUndefined();
		expect(video.seeks).toEqual([600]);
		expect(video.crossOrigin).toBe("anonymous");

		const ready = nextReady();
		video.emit("seeked");
		await ready;
		expect(preview.frameAt(600)).toBe("frame@600");
	});

	it("shares one capture between hover times in the same bucket", async () => {
		const { video, preview, nextReady } = setup();

		preview.frameAt(600);
		const ready = nextReady();
		video.emit("seeked");
		await ready;

		expect(preview.frameAt(600 + HOVER_PREVIEW_BUCKET_SECONDS / 4)).toBe(
			"frame@600",
		);
		expect(video.seeks).toEqual([600]);
	});

	it("reuses the seek in flight while the pointer stays in its bucket", async () => {
		const { video, preview, nextReady } = setup();

		preview.frameAt(600);
		preview.frameAt(600 + HOVER_PREVIEW_BUCKET_SECONDS / 4);
		preview.frameAt(600 - HOVER_PREVIEW_BUCKET_SECONDS / 4);

		const ready = nextReady();
		video.emit("seeked");
		await ready;
		expect(video.seeks).toEqual([600]);
		expect(preview.frameAt(600)).toBe("frame@600");
	});

	it("keeps only the last time asked for while a capture runs", async () => {
		const { video, preview, nextReady } = setup();

		preview.frameAt(10);
		preview.frameAt(11);
		preview.frameAt(12);
		expect(video.seeks).toEqual([10]);

		video.emit("seeked");
		await vi.waitFor(() => expect(video.seeks).toEqual([10, 12]));

		const ready = nextReady();
		video.emit("seeked");
		await ready;
		expect(preview.frameAt(12)).toBe("frame@12");
	});

	it("captures nothing after dispose and releases the video's source", async () => {
		vi.useFakeTimers();
		const capture = vi.fn(() => "frame");
		const { video, preview } = setup(capture);

		preview.frameAt(5);
		preview.dispose();
		video.emit("seeked");
		await vi.runAllTimersAsync();

		expect(capture).not.toHaveBeenCalled();
		expect(video.src).toBe("");
		expect(video.load).toHaveBeenCalledOnce();
		expect(preview.frameAt(5)).toBeUndefined();
		expect(video.seeks).toEqual([5]);
	});
});
