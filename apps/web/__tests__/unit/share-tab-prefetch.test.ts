import { Video } from "@cap/web-domain";
import { QueryClient } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
	noteTranscriptQuery,
	prefetchNoteTranscript,
} from "@/app/s/[videoId]/_components/note/note-transcript-query";
import { shareTabPrefetch } from "@/app/s/[videoId]/_components/share-tab-prefetch";

const mocks = vi.hoisted(() => ({ getNoteTranscript: vi.fn() }));

vi.mock("@/actions/videos/get-note-transcript", () => ({
	getNoteTranscript: mocks.getNoteTranscript,
}));

const noteId = Video.VideoId.make("note-1");
const turns = [{ speaker: "Alex Morgan", startMs: 0, text: "Shall we start?" }];

describe("share tab prefetch", () => {
	it("warms the video tabs on a video page", () => {
		expect(shareTabPrefetch("summary", false)).toBe("summary");
		expect(shareTabPrefetch("transcript", false)).toBe("transcript");
		expect(shareTabPrefetch("activity", false)).toBeNull();
		expect(shareTabPrefetch("settings", false)).toBeNull();
	});

	it("warms only the note transcript on a note page", () => {
		expect(shareTabPrefetch("transcript", true)).toBe("noteTranscript");
		expect(shareTabPrefetch("summary", true)).toBeNull();
		expect(shareTabPrefetch("activity", true)).toBeNull();
	});
});

describe("note transcript prefetch", () => {
	beforeEach(() => {
		mocks.getNoteTranscript.mockReset();
	});

	it("loads the turns once and shares them with the tab's query", async () => {
		mocks.getNoteTranscript.mockResolvedValue({ success: true, turns });
		const queryClient = new QueryClient();

		prefetchNoteTranscript(queryClient, noteId, 1);
		prefetchNoteTranscript(queryClient, noteId, 1);
		const loaded = await queryClient.fetchQuery(noteTranscriptQuery(noteId, 1));
		prefetchNoteTranscript(queryClient, noteId, 1);

		expect(loaded).toEqual(turns);
		expect(mocks.getNoteTranscript).toHaveBeenCalledTimes(1);
		expect(mocks.getNoteTranscript).toHaveBeenCalledWith(noteId);
	});

	it("loads again for a new version of the note", async () => {
		mocks.getNoteTranscript.mockResolvedValue({ success: true, turns });
		const queryClient = new QueryClient();

		prefetchNoteTranscript(queryClient, noteId, 1);
		await queryClient.fetchQuery(noteTranscriptQuery(noteId, 1));
		prefetchNoteTranscript(queryClient, noteId, 2);
		await queryClient.fetchQuery(noteTranscriptQuery(noteId, 2));

		expect(mocks.getNoteTranscript).toHaveBeenCalledTimes(2);
	});

	it("leaves a failed load for the tab to retry", async () => {
		mocks.getNoteTranscript.mockResolvedValue({ success: false });
		const queryClient = new QueryClient();

		prefetchNoteTranscript(queryClient, noteId, 1);
		await expect(
			queryClient.fetchQuery(noteTranscriptQuery(noteId, 1)),
		).rejects.toThrow("Transcript unavailable");
		prefetchNoteTranscript(queryClient, noteId, 1);

		expect(mocks.getNoteTranscript).toHaveBeenCalledTimes(1);
		expect(
			queryClient.getQueryData(noteTranscriptQuery(noteId, 1).queryKey),
		).toBeUndefined();

		mocks.getNoteTranscript.mockResolvedValue({ success: true, turns });
		await expect(
			queryClient.fetchQuery(noteTranscriptQuery(noteId, 1)),
		).resolves.toEqual(turns);
		expect(mocks.getNoteTranscript).toHaveBeenCalledTimes(2);
	});
});
