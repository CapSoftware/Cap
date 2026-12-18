// @vitest-environment jsdom

import type { Video } from "@cap/web-domain";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import RecorderSurface from "@/app/s/[videoId]/_components/timeline/recording/RecorderSurface";
import type { VoiceRecording } from "@/app/s/[videoId]/_components/timeline/recording/useVoiceRecorder";

const mocks = vi.hoisted(() => ({
	upload: vi.fn(),
	create: vi.fn(),
	close: vi.fn(),
	optimistic: vi.fn(),
	success: vi.fn(),
	error: vi.fn(),
	info: vi.fn(),
}));
vi.mock("@cap/web-domain", () => ({
	Comment: { CommentId: { make: (id: string) => id } },
}));
vi.mock("@cap/recorder-core", () => ({ InstantRecordingUploader: vi.fn() }));
vi.mock("@/utils/upload-target", () => ({ uploadWithTarget: mocks.upload }));
vi.mock("@/actions/videos/new-media-comment", () => ({
	newMediaComment: mocks.create,
}));
vi.mock("@/app/Layout/AuthContext", () => ({
	useCurrentUser: () => ({ id: "reviewer", name: "Reviewer", imageUrl: null }),
}));
vi.mock("sonner", () => ({
	toast: {
		loading: () => 1,
		error: mocks.error,
		info: mocks.info,
		success: vi.fn(),
	},
}));
vi.mock(
	"@/app/(org)/dashboard/caps/components/web-recorder-dialog/recording-conversion",
	() => ({
		captureThumbnail: vi.fn(),
	}),
);
vi.mock(
	"@/app/s/[videoId]/_components/timeline/recording/convert-comment-media",
	() => ({
		normalizeCommentMedia: async (take: VoiceRecording) => take,
	}),
);
vi.mock(
	"@/app/s/[videoId]/_components/timeline/recording/CameraRecorderPanel",
	() => ({
		CameraRecorderPanel: () => null,
	}),
);
vi.mock(
	"@/app/s/[videoId]/_components/timeline/recording/ScreenRecorderPanel",
	() => ({
		ScreenRecorderPanel: () => null,
	}),
);
vi.mock(
	"@/app/s/[videoId]/_components/timeline/recording/MediaPreviewPanel",
	() => ({
		MediaPreviewPanel: () => null,
	}),
);
vi.mock(
	"@/app/s/[videoId]/_components/timeline/recording/VoiceRecorderPanel",
	() => ({
		VoiceRecorderPanel: ({
			onFinish,
		}: {
			onFinish: (take: VoiceRecording) => void;
		}) => (
			<button type="button" onClick={() => onFinish(take)}>
				Send
			</button>
		),
	}),
);

const take: VoiceRecording = {
	blob: new Blob(["take"], { type: "audio/webm" }),
	mime: "audio/webm;codecs=opus",
	durationSeconds: 4,
	waveform: [0.5],
};
let root: Root;
let host: HTMLDivElement;

beforeEach(() => {
	vi.clearAllMocks();
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal(
		"URL",
		class extends URL {
			static createObjectURL = vi.fn(() => "blob:take");
			static revokeObjectURL = vi.fn();
		},
	);
	vi.stubGlobal(
		"fetch",
		vi.fn(async () =>
			Response.json({
				commentId: "saved",
				uploadToken: "token",
				upload: { url: "upload" },
			}),
		),
	);
	mocks.upload.mockResolvedValue(undefined);
	mocks.create.mockResolvedValue({ id: "saved" });
	window.history.replaceState(null, "", "/s/original");
	host = document.createElement("div");
	document.body.append(host);
	root = createRoot(host);
});
afterEach(async () => {
	await act(async () => root.unmount());
	host.remove();
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

async function failSend() {
	await act(async () =>
		root.render(
			<RecorderSurface
				kind="voice"
				timestamp={17}
				videoId={"original" as Video.VideoId}
				onClose={mocks.close}
				onOptimisticComment={mocks.optimistic}
				onCommentSuccess={mocks.success}
			/>,
		),
	);
	await act(async () => host.querySelector("button")?.click());
	expect(mocks.error).toHaveBeenCalledOnce();
	const options = mocks.error.mock.calls[0]?.[1] as {
		action: { label: string; onClick: (event: Event) => void };
		cancel?: { label: string; onClick: () => void };
		onDismiss: () => void;
	};
	return options;
}

it("retries an upload once with the same take and timestamp", async () => {
	mocks.upload.mockRejectedValueOnce(new Error("Offline"));
	const { action } = await failSend();
	expect(action.label).toBe("Retry");
	expect(mocks.create).not.toHaveBeenCalled();
	await act(async () => {
		action.onClick(new Event("click"));
		action.onClick(new Event("click"));
	});
	expect(mocks.upload).toHaveBeenCalledTimes(2);
	expect(mocks.upload.mock.calls[1]?.[0].body).toBe(take.blob);
	expect(mocks.create).toHaveBeenCalledExactlyOnceWith(
		expect.objectContaining({ timestamp: 17, videoId: "original" }),
	);
	expect(mocks.success).toHaveBeenCalledOnce();
	expect(mocks.close).toHaveBeenCalledOnce();
});

it("offers a local copy without retrying an unconfirmed comment write", async () => {
	mocks.create.mockRejectedValueOnce(new Error("Lost response"));
	const { action, cancel } = await failSend();
	expect(action.label).toBe("Save recording");
	expect(cancel).toBeUndefined();
	const click = vi
		.spyOn(HTMLAnchorElement.prototype, "click")
		.mockImplementation(() => {});
	action.onClick(new Event("click"));
	expect(click).toHaveBeenCalledOnce();
	expect(URL.createObjectURL).toHaveBeenLastCalledWith(take.blob);
	expect(mocks.create).toHaveBeenCalledOnce();
});

it("keeps Save available if Retry is clicked on another Cap", async () => {
	mocks.upload.mockRejectedValueOnce(new Error("Offline"));
	const { action, cancel } = await failSend();
	window.history.replaceState(null, "", "/s/other");
	const event = new Event("click", { cancelable: true });
	action.onClick(event);
	expect(event.defaultPrevented).toBe(true);
	expect(mocks.info).toHaveBeenCalledOnce();
	const click = vi
		.spyOn(HTMLAnchorElement.prototype, "click")
		.mockImplementation(() => {});
	cancel?.onClick();
	expect(click).toHaveBeenCalledOnce();
	expect(mocks.upload).toHaveBeenCalledOnce();
	expect(mocks.create).not.toHaveBeenCalled();
});

it("releases the failed take on dismissal", async () => {
	mocks.upload.mockRejectedValueOnce(new Error("Offline"));
	const { action, cancel, onDismiss } = await failSend();
	onDismiss();
	action.onClick(new Event("click"));
	cancel?.onClick();
	expect(URL.createObjectURL).toHaveBeenCalledOnce();
	expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:take");
	expect(mocks.upload).toHaveBeenCalledOnce();
});
