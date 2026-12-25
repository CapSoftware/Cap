// @vitest-environment jsdom

import {
	QueryClient,
	QueryClientProvider,
	useQuery,
} from "@tanstack/react-query";
import { act, type ButtonHTMLAttributes, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Transcript } from "@/app/s/[videoId]/_components/tabs/Transcript";
import type { VideoData } from "@/app/s/[videoId]/types";
import { videoStatusQueryOptions } from "@/lib/video-status-query";

type Status = VideoData["transcriptionStatus"];

const mocks = vi.hoisted(() => ({
	getVideoStatus: vi.fn(),
	getTranscript: vi.fn(),
}));

vi.mock("@/actions/videos/get-status", () => ({
	getVideoStatus: mocks.getVideoStatus,
}));
vi.mock("@/actions/videos/get-transcript", () => ({
	getTranscript: mocks.getTranscript,
}));
vi.mock("@/actions/videos/edit-transcript", () => ({
	editTranscriptEntry: vi.fn(),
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

const corrected =
	"WEBVTT\n\n1\n00:00:00.000 --> 00:00:03.000\nTyped by the owner\n";
const loaded = { success: true, content: corrected, message: "ok" };
const missing = { success: false, message: "Transcript file not found" };
const failed = { success: false, message: "Failed to fetch transcript" };

const video = {
	id: "video-1",
	owner: { id: "owner", isPro: true },
	name: "Recording",
	source: { type: "desktopMP4" },
	createdAt: new Date("2026-01-01"),
	metadata: null,
} as unknown as VideoData;

/** What the server holds, whatever this tab last saw. */
let serverStatus: Status;
let routeStatus: number;
let retries: number;
let onRoute: () => void;
let queryClient: QueryClient;
let container: HTMLDivElement;
let root: Root;

const statusResult = (transcriptionStatus: Status) => ({
	transcriptionStatus,
	aiGenerationStatus: null,
	name: null,
	aiTitle: null,
	summary: null,
	chapters: null,
});

function Page({ shown }: { shown: Status }) {
	const { data } = useQuery({
		...videoStatusQueryOptions(video.id),
		initialData: statusResult(shown),
		staleTime: Number.POSITIVE_INFINITY,
	});
	return createElement(Transcript, {
		data: { ...video, transcriptionStatus: data?.transcriptionStatus ?? null },
	});
}

async function settle() {
	await act(async () => {
		for (let i = 0; i < 20; i++) await new Promise((r) => setTimeout(r, 0));
	});
}

async function open(shown: Status) {
	await act(async () => {
		root.render(
			createElement(
				QueryClientProvider,
				{ client: queryClient },
				createElement(Page, { shown }),
			),
		);
	});
	await settle();
}

const retryButton = () =>
	Array.from(container.querySelectorAll("button")).find((button) =>
		/^retry transcription$/i.test(button.textContent ?? ""),
	);

async function clickRetry() {
	const button = retryButton();
	if (!button) throw new Error(`No retry button: ${container.textContent}`);
	await act(async () => button.click());
	await settle();
}

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	serverStatus = "ERROR";
	routeStatus = 200;
	retries = 0;
	onRoute = () => {
		serverStatus = "PROCESSING";
	};
	mocks.getVideoStatus.mockImplementation(async () =>
		statusResult(serverStatus),
	);
	mocks.getTranscript.mockResolvedValue(loaded);
	vi.stubGlobal(
		"fetch",
		vi.fn(async (url: string, init?: RequestInit) => {
			if (
				url !== "/api/videos/video-1/retry-transcription" ||
				init?.method !== "POST"
			)
				throw new Error(`Unexpected request: ${url}`);
			retries++;
			onRoute();
			return Response.json({}, { status: routeStatus });
		}),
	);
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

describe("retry button in the transcript tab", () => {
	it.each<Status>(["ERROR", "NO_AUDIO"])(
		"shows a transcript that finished after the tab showed %s",
		async (shown) => {
			await open(shown);
			serverStatus = "COMPLETE";
			await clickRetry();
			expect(retries).toBe(0);
			expect(container.textContent).toContain("Typed by the owner");
		},
	);

	it("shows a transcription that is already running", async () => {
		await open("ERROR");
		serverStatus = "PROCESSING";
		await clickRetry();
		expect(retries).toBe(0);
		expect(container.textContent).toContain("Transcribing audio");
	});

	it("loads a finished transcript again after a failed request", async () => {
		serverStatus = "COMPLETE";
		mocks.getTranscript.mockResolvedValueOnce(failed);
		await open("COMPLETE");
		await clickRetry();
		expect(retries).toBe(0);
		expect(container.textContent).toContain("Typed by the owner");
	});

	it("does not make the transcript anew while loading keeps failing", async () => {
		serverStatus = "COMPLETE";
		mocks.getTranscript.mockResolvedValue(failed);
		await open("COMPLETE");
		await clickRetry();
		expect(retries).toBe(0);
		expect(container.textContent).toContain("Failed to retry");
		expect(retryButton()).toBeDefined();
	});

	it.each([
		["gone", missing],
		["empty", { success: true, content: "", message: "ok" }],
		["blank", { success: true, content: " \n\n", message: "ok" }],
	])("makes the transcript anew when its file is %s", async (_case, result) => {
		serverStatus = "COMPLETE";
		mocks.getTranscript.mockResolvedValue(result);
		await open("COMPLETE");
		await clickRetry();
		expect(retries).toBe(1);
		expect(container.textContent).toContain("Transcribing audio");
	});

	it("keeps a finished transcript that has only its header", async () => {
		await open("ERROR");
		serverStatus = "COMPLETE";
		mocks.getTranscript.mockResolvedValue({ ...loaded, content: "WEBVTT" });
		await clickRetry();
		expect(retries).toBe(0);
		expect(retryButton()).toBeUndefined();
	});

	it.each<Status>(["ERROR", "NO_AUDIO", null])(
		"starts again when the status is still %s",
		async (status) => {
			serverStatus = status;
			await open(status);
			await clickRetry();
			expect(retries).toBe(1);
			expect(container.textContent).toContain("Transcribing audio");
		},
	);

	it("shows the running transcription when reading the status started it", async () => {
		serverStatus = null;
		await open(null);
		serverStatus = "PROCESSING";
		await clickRetry();
		expect(retries).toBe(0);
		expect(container.textContent).toContain("Transcribing audio");
	});

	it("refreshes when the server refuses because the transcript just finished", async () => {
		await open("ERROR");
		routeStatus = 409;
		onRoute = () => {
			serverStatus = "COMPLETE";
		};
		await clickRetry();
		expect(retries).toBe(1);
		expect(container.textContent).toContain("Typed by the owner");
		expect(container.textContent).not.toContain("Failed to retry");
	});

	it("leaves the decision to the server when the status cannot be read", async () => {
		await open("ERROR");
		mocks.getVideoStatus.mockRejectedValueOnce(new Error("offline"));
		await clickRetry();
		expect(retries).toBe(1);
		expect(container.textContent).toContain("Transcribing audio");
	});

	it("says so when the retry fails", async () => {
		await open("ERROR");
		routeStatus = 500;
		onRoute = () => {};
		await clickRetry();
		expect(container.textContent).toContain("Failed to retry");
		expect(retryButton()).toBeDefined();
	});
});
