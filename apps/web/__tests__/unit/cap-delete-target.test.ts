import { describe, expect, it } from "vitest";
import { isCapInSelection } from "@/app/(org)/dashboard/caps/components/cap-delete-target";

describe("a card's Delete and the dashboard's selection", () => {
	it("covers the selection only when the card is in it", () => {
		expect(isCapInSelection(["cap-1", "cap-2"], "cap-2")).toBe(true);
	});

	it("leaves a selection made on another page alone", () => {
		// Selecting on page 1 and paging to 2 keeps the selection, so a card on
		// page 2 is not in it and its Delete must not remove the page-1 Caps.
		expect(isCapInSelection(["cap-from-page-1"], "cap-from-page-2")).toBe(
			false,
		);
	});

	it("treats an empty selection as covering nothing", () => {
		expect(isCapInSelection([], "cap-1")).toBe(false);
	});
});
