// @vitest-environment jsdom

import { act, createElement, type ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AudioTranscriptRow } from "@/actions/developers/transcripts";
import { button, click, openStage, type Stage } from "./infra-console-harness";

type Listed = {
	ok: true;
	transcripts: AudioTranscriptRow[];
	hasMore: boolean;
};

const mocks = vi.hoisted(() => ({
	toast: { success: vi.fn(), error: vi.fn() },
	list: vi.fn(),
	refresh: vi.fn(),
}));

vi.mock("next/navigation", () => ({
	useRouter: () => ({
		refresh: mocks.refresh,
		push: vi.fn(),
		replace: vi.fn(),
	}),
}));
vi.mock("next/link", () => ({
	default: ({ href, children }: { href: string; children: ReactNode }) =>
		createElement("a", { href }, children),
}));
vi.mock("next/font/google", () => ({
	Geist: () => ({ variable: "sans" }),
	Geist_Mono: () => ({ variable: "mono" }),
}));
vi.mock("sonner", () => ({ toast: mocks.toast }));
vi.mock("@/actions/developers/delete-video", () => ({
	deleteDeveloperVideo: vi.fn(),
}));
vi.mock("@/actions/developers/transcripts", () => ({
	listAudioTranscripts: mocks.list,
	createAudioTranscriptUpload: vi.fn(),
	startAudioTranscript: vi.fn(),
	readAudioTranscript: vi.fn(),
	deleteAudioTranscript: vi.fn(),
}));
vi.mock("@/lib/developer-transcripts", () => ({
	TRANSCRIPT_MAX_UPLOAD_BYTES: 2 * 1024 * 1024 * 1024,
}));

const { AudioClient } = await import(
	"@/app/(infra)/dashboard/infra/[appId]/audio/audio-client"
);

const transcript = (
	id: string,
	status: AudioTranscriptRow["status"],
	createdAt = "2026-11-12T10:00:00.000Z",
): AudioTranscriptRow => ({
	id,
	name: id,
	status,
	durationSeconds: status === "complete" ? 12 : null,
	costMicroCredits: status === "complete" ? 330 : 0,
	noSpeech: false,
	errorMessage: null,
	createdAt,
});

let stage: Stage;

const show = (rows: AudioTranscriptRow[]) =>
	stage.render(
		createElement(AudioClient, {
			appId: "a1",
			initialTranscripts: rows,
			initialHasMore: true,
			available: true,
			canTranscribe: true,
			creditNeeded: "$0.05",
			creditBalance: "$30.00",
			pricePerHour: "$0.10",
		}),
	);

async function listAfterShowMore(rows: AudioTranscriptRow[], hasMore = false) {
	const listed = Promise.withResolvers<Listed>();
	mocks.list.mockReturnValue(listed.promise);
	await click(button("Show more"));
	expect(mocks.list).toHaveBeenCalledTimes(1);
	await act(async () => {
		listed.resolve({ ok: true, transcripts: rows, hasMore });
		await listed.promise;
	});
}

beforeEach(() => {
	stage = openStage();
	mocks.list.mockReset();
	mocks.refresh.mockReset();
});

afterEach(async () => {
	await stage.close();
});

describe("audio page credit balance", () => {
	it("refreshes the page once the last transcript in progress finishes", async () => {
		await show([transcript("t1", "processing")]);
		expect(mocks.refresh).not.toHaveBeenCalled();

		await listAfterShowMore([transcript("t1", "complete")]);

		expect(mocks.refresh).toHaveBeenCalledTimes(1);
	});

	it("refreshes when one transcript finishes while another is still running", async () => {
		await show([
			transcript("t1", "processing"),
			transcript("t2", "processing"),
		]);

		await listAfterShowMore([
			transcript("t1", "complete"),
			transcript("t2", "processing"),
		]);

		expect(mocks.refresh).toHaveBeenCalledTimes(1);
	});

	it("refreshes when a new transcript shows up already finished", async () => {
		await show([transcript("t1", "complete")]);

		await listAfterShowMore([
			transcript("t2", "complete", "2026-11-12T10:05:00.000Z"),
			transcript("t1", "complete"),
		]);

		expect(mocks.refresh).toHaveBeenCalledTimes(1);
	});

	it("refreshes for a new finished transcript made in the same second as the newest seen", async () => {
		await show([transcript("t1", "complete")]);

		await listAfterShowMore([
			transcript("t2", "complete"),
			transcript("t1", "complete"),
		]);

		expect(mocks.refresh).toHaveBeenCalledTimes(1);
	});

	it("refreshes when a transcript that left the list unfinished comes back finished", async () => {
		await show([
			transcript("t2", "processing", "2026-11-12T10:05:00.000Z"),
			transcript("t1", "processing"),
		]);
		await listAfterShowMore(
			[transcript("t2", "processing", "2026-11-12T10:05:00.000Z")],
			true,
		);
		mocks.list.mockReset();

		await listAfterShowMore([
			transcript("t2", "processing", "2026-11-12T10:05:00.000Z"),
			transcript("t1", "complete"),
		]);

		expect(mocks.refresh).toHaveBeenCalledTimes(1);
	});

	it("does not refresh when older finished transcripts load", async () => {
		await show([transcript("t2", "complete", "2026-11-12T10:05:00.000Z")]);

		await listAfterShowMore([
			transcript("t2", "complete", "2026-11-12T10:05:00.000Z"),
			transcript("t1", "complete"),
			transcript("t0", "error", "2026-11-12T09:00:00.000Z"),
		]);

		expect(mocks.refresh).not.toHaveBeenCalled();
	});

	it("does not refresh when an upload moves on to the queue", async () => {
		await show([transcript("t1", "uploading")]);

		await listAfterShowMore([transcript("t1", "queued")]);

		expect(mocks.refresh).not.toHaveBeenCalled();
	});

	it("does not refresh when a finished transcript leaves the list", async () => {
		await show([transcript("t2", "complete"), transcript("t1", "complete")]);

		await listAfterShowMore([transcript("t2", "complete")]);

		expect(mocks.refresh).not.toHaveBeenCalled();
	});

	it("does not refresh while a transcript is still in progress", async () => {
		await show([transcript("t1", "processing")]);

		await listAfterShowMore([transcript("t1", "processing")]);

		expect(mocks.refresh).not.toHaveBeenCalled();
	});
});
