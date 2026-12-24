import { beforeEach, describe, expect, it, vi } from "vitest";
import { readableNoteExcerpts } from "@/lib/note-excerpts";

const viewableNoteIds = vi.hoisted(() =>
	vi.fn(async (_ids: readonly string[]) => new Set(["open"])),
);
vi.mock("@/lib/note-view-access", () => ({ viewableNoteIds }));

const card = (id: string, ownerId = "owner", isNote = true) => ({
	id,
	ownerId,
	isNote,
	noteExcerpt: isNote ? `text of ${id}` : null,
});

beforeEach(() => {
	viewableNoteIds.mockClear();
});

describe("note excerpts on cards", () => {
	it("shows other people's notes only when the viewer can open them", async () => {
		const cards = [card("open"), card("closed"), card("mine", "viewer")];

		const excerptOf = await readableNoteExcerpts(cards, "viewer");

		expect(cards.map(excerptOf)).toEqual([
			"text of open",
			null,
			"text of mine",
		]);
		expect(viewableNoteIds).toHaveBeenCalledWith(["open", "closed"]);
	});

	it("asks nothing when no one else's note is listed", async () => {
		const cards = [card("clip", "owner", false), card("mine", "viewer")];

		const excerptOf = await readableNoteExcerpts(cards, "viewer");

		expect(cards.map(excerptOf)).toEqual([null, "text of mine"]);
		expect(viewableNoteIds).not.toHaveBeenCalled();
	});
});
