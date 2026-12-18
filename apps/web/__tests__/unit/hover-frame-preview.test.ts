import { describe, expect, it, vi } from "vitest";
import {
	createHoverFramePreview,
	HOVER_PREVIEW_BUCKET_SECONDS,
} from "@/app/s/[videoId]/_components/hover-frame-preview";

type Listener = () => void;

/** A video that records where it is told to seek, and answers when told to. */
function fakeVideo() {
	const listeners = new Map<string, Set<Listener>>();
	const seeks: number[] = [];
	let currentTime = 0;
	return {
		readyState: 1,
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
			listeners.set(type, (listeners.get(type) ?? new Set()).add(listener));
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
	it("captures at the hovered time, on its own video", async () => {
		const video = fakeVideo();
		const preview = createHoverFramePreview({
			source: () => "blob:recording",
			createVideo: () => video,
			capture: (element) => `frame@${element.currentTime}`,
		});

		expect(preview.frameAt(600)).toBeUndefined();
		await settle();
		expect(video.seeks).toEqual([600]);

		video.emit("seeked");
		await settle();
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

		expect(preview.frameAt(600 + HOVER_PREVIEW_BUCKET_SECONDS / 4)).toBe(
			"frame@600",
		);
		expect(video.seeks).toEqual([600]);
	});

	it("keeps only the last time asked for while a capture runs", async () => {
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

	it("captures nothing after dispose", async () => {
		const video = fakeVideo();
		const capture = vi.fn(() => "frame");
		const preview = createHoverFramePreview({
			source: () => "blob:recording",
			createVideo: () => video,
			capture,
		});

		preview.frameAt(5);
		preview.dispose();
		await settle();
		await settle();
		expect(capture).not.toHaveBeenCalled();
	});
});
