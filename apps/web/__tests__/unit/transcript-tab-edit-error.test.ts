// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, type ButtonHTMLAttributes, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Transcript } from "@/app/s/[videoId]/_components/tabs/Transcript";
import type { VideoData } from "@/app/s/[videoId]/types";

const mocks = vi.hoisted(() => ({
	getTranscript: vi.fn(),
	editTranscriptEntry: vi.fn(),
	toastError: vi.fn(),
}));

vi.mock("@/actions/videos/get-status", () => ({
	getVideoStatus: vi.fn(),
}));
vi.mock("@/actions/videos/get-transcript", () => ({
	getTranscript: mocks.getTranscript,
}));
vi.mock("@/actions/videos/edit-transcript", () => ({
	editTranscriptEntry: mocks.editTranscriptEntry,
}));
vi.mock("@/components/lazy-toast", () => ({
	toast: { error: mocks.toastError },
}));
vi.mock("@cap/ui", () => ({
	Button: ({
		children,
		onClick,
		disabled,
	}: ButtonHTMLAttributes<HTMLButtonElement>) =>
		createElement("button", { type: "button", onClick, disabled }, children),
}));
vi.mock("hooks/use-live-transcript", () => ({
	useLiveTranscript: () => ({ data: null }),
}));
vi.mock("@/app/Layout/AuthContext", () => ({
	useCurrentUser: () => ({ id: "owner" }),
}));
vi.mock("@/app/s/[videoId]/_components/CaptionContext", () => ({
	useCaptionContext: () => ({
		selectedLanguage: "original",
		currentVttContent: null,
		availableTranslations: [],
	}),
}));

const vtt = "WEBVTT\n\n1\n00:00:00.000 --> 00:00:03.000\nTyped by the owner\n";

const video = {
	id: "video-1",
	owner: { id: "owner", isPro: true },
	name: "Recording",
	source: { type: "desktopMP4" },
	createdAt: new Date("2026-01-01"),
	metadata: null,
	transcriptionStatus: "COMPLETE",
} as unknown as VideoData;

let queryClient: QueryClient;
let container: HTMLDivElement;
let root: Root;

const editButton = () =>
	container.querySelector<HTMLButtonElement>(
		'button[aria-label="Edit transcript entry"]',
	);
const saveButton = () =>
	Array.from(container.querySelectorAll("button")).find(
		(button) => button.textContent === "Save",
	);

type SaveResult = { success: boolean; message: string };

async function saveAnEdit(
	answer: (reply: PromiseWithResolvers<SaveResult>) => void,
) {
	const reply = Promise.withResolvers<SaveResult>();
	mocks.editTranscriptEntry.mockReturnValue(reply.promise);
	await act(async () => {
		root.render(
			createElement(
				QueryClientProvider,
				{ client: queryClient },
				createElement(Transcript, { data: video }),
			),
		);
	});
	const edit = await vi.waitFor(() => {
		const button = editButton();
		if (!button) throw new Error(`No edit button: ${container.textContent}`);
		return button;
	});
	await act(async () => edit.click());
	const save = saveButton();
	if (!save) throw new Error(`No save button: ${container.textContent}`);
	await act(async () => save.click());
	expect(mocks.editTranscriptEntry).toHaveBeenCalledTimes(1);
	await act(async () => {
		answer(reply);
		await reply.promise.catch(() => undefined);
	});
}

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	mocks.getTranscript.mockResolvedValue({
		success: true,
		content: vtt,
		message: "ok",
	});
	mocks.editTranscriptEntry.mockReset();
	mocks.toastError.mockReset();
	queryClient = new QueryClient();
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	queryClient.clear();
	container.remove();
	vi.unstubAllGlobals();
});

describe("saving a transcript edit on the share page", () => {
	it("says why when the server refuses the edit", async () => {
		await saveAnEdit((reply) =>
			reply.resolve({ success: false, message: "Transcript entry not found" }),
		);
		expect(mocks.toastError).toHaveBeenCalledWith("Transcript entry not found");
		expect(saveButton()).toBeDefined();
	});

	it("says the edit failed when the request throws", async () => {
		await saveAnEdit((reply) => reply.reject(new Error("network")));
		expect(mocks.toastError).toHaveBeenCalledWith(
			"Failed to update transcript entry",
		);
	});

	it("shows no error when the edit is saved", async () => {
		await saveAnEdit((reply) =>
			reply.resolve({
				success: true,
				message: "Transcript entry updated successfully",
			}),
		);
		expect(saveButton()).toBeUndefined();
		expect(mocks.toastError).not.toHaveBeenCalled();
	});
});
