import { describe, expect, it, vi } from "vitest";
import {
	createHoverFramePreview,
	HOVER_PREVIEW_BUCKET_SECONDS,
} from "@/app/s/[videoId]/_components/hover-frame-preview";

type Listener = () => void;

/** A video element that records where it is told to seek, and answers when told to. */
function fakeVideo() {
	const listeners = new Map<string, Set<Listener>>();
	const seeks: number[] = [];
	let currentTime = 0;
	return {
		readyState: 1,
		videoWidth: 1920,
		videoHeight: 1080,
		muted: false,
		playsInline: false,
		preload: "",
		src: "",
		get currentTime() {
			return currentTime;
		},
		set currentTime(value: number) {
			currentTime = value;
			seeks.push(value);
		},
		seeks,
		addEventListener(type: string, listener: Listener) {
			const set = listeners.get(type) ?? new Set<Listener>();
			set.add(listener);
			listeners.set(type, set);
		},
		removeEventListener(type: string, listener: Listener) {
			listeners.get(type)?.delete(listener);
		},
		emit(type: string) {
			for (const listener of [...(listeners.get(type) ?? [])]) listener();
		},
	} as unknown as HTMLVideoElement & {
		seeks: number[];
		emit(type: string): void;
	};
}

const settle = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

describe("the seek bar's hover preview", () => {
	it("captures the frame at the time under the pointer, not the playing one", async () => {
		const video = fakeVideo();
		const ready = vi.fn();
		const preview = createHoverFramePreview({
			source: () => "blob:recording",
			createVideo: () => video,
			capture: (element) => `frame@${element.currentTime}`,
			onReady: ready,
		});

		expect(preview.frameAt(600)).toBeUndefined();
		await settle();
		expect(video.seeks).toEqual([600]);

		video.emit("seeked");
		await settle();
		expect(ready).toHaveBeenCalledTimes(1);
		expect(preview.frameAt(600)).toBe("frame@600");
	});

	it("shares one capture between hover times in the same bucket", async () => {
		const video = fakeVideo();
		const preview = createHoverFramePreview({
			source: () => "blob:recording",
			createVideo: () => video,
			capture: (element) => `frame@${element.currentTime}`,
		});

		preview.frameAt(600);
		await settle();
		video.emit("seeked");
		await settle();

		const near = 600 + HOVER_PREVIEW_BUCKET_SECONDS / 4;
		expect(preview.frameAt(near)).toBe("frame@600");
		expect(video.seeks).toEqual([600]);
	});

	it("seeks the last time the pointer asked for while a capture is running", async () => {
		const video = fakeVideo();
		const preview = createHoverFramePreview({
			source: () => "blob:recording",
			createVideo: () => video,
			capture: (element) => `frame@${element.currentTime}`,
		});

		preview.frameAt(10);
		preview.frameAt(11);
		preview.frameAt(12);
		await settle();
		expect(video.seeks).toEqual([10]);

		video.emit("seeked");
		await settle();
		await settle();
		expect(video.seeks).toEqual([10, 12]);

		video.emit("seeked");
		await settle();
		await settle();
		expect(preview.frameAt(12)).toBe("frame@12");
	});

	it("captures nothing without a source, and nothing after dispose", async () => {
		const video = fakeVideo();
		const capture = vi.fn(() => "frame");
		let source: string | null = null;
		const preview = createHoverFramePreview({
			source: () => source,
			createVideo: () => video,
			capture,
		});

		expect(preview.frameAt(5)).toBeUndefined();
		await settle();
		expect(capture).not.toHaveBeenCalled();

		source = "blob:recording";
		preview.frameAt(5);
		preview.dispose();
		await settle();
		expect(capture).not.toHaveBeenCalled();
	});
});
