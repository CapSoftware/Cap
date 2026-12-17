// @vitest-environment jsdom

import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
	UploadingProvider,
	useUploadingContext,
} from "@/app/(org)/dashboard/caps/UploadingContext";

const leavePrompted = () => {
	const leaving = new Event("beforeunload", { cancelable: true });
	window.dispatchEvent(leaving);
	return leaving.defaultPrevented;
};

describe("dashboard leave guard", () => {
	let root: Root | null;
	let container: HTMLDivElement;
	let uploading: ReturnType<typeof useUploadingContext>;

	beforeEach(async () => {
		vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
		container = document.createElement("div");
		document.body.append(container);
		root = createRoot(container);
		function Capture() {
			uploading = useUploadingContext();
			return null;
		}
		await act(async () =>
			root?.render(
				createElement(UploadingProvider, null, createElement(Capture)),
			),
		);
	});

	afterEach(async () => {
		await act(async () => root?.unmount());
		root = null;
		container.remove();
		vi.unstubAllGlobals();
	});

	it("asks before leaving while an upload is running", async () => {
		expect(leavePrompted()).toBe(false);
		await act(async () =>
			uploading.setUploadStatus({
				status: "uploadingVideo",
				capId: "video",
				progress: 50,
				thumbnailUrl: undefined,
			}),
		);
		expect(leavePrompted()).toBe(true);
	});

	it("lets the page leave right after the upload clears, before React re-renders", async () => {
		await act(async () =>
			uploading.setUploadStatus({ status: "serverProcessing", capId: "video" }),
		);
		expect(leavePrompted()).toBe(true);
		let promptedDuringClear: boolean | undefined;
		await act(async () => {
			uploading.setUploadStatus(undefined);
			promptedDuringClear = leavePrompted();
		});
		expect(promptedDuringClear).toBe(false);
	});
});
