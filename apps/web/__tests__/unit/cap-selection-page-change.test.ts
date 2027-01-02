// @vitest-environment jsdom

import type { Video } from "@cap/web-domain";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	resolve: null as
		| ((value: { ids: string[]; truncated: boolean }) => void)
		| null,
	reject: null as ((error: Error) => void) | null,
	toastError: vi.fn(),
}));

vi.mock("@/actions/caps/list-view-ids", () => ({
	listCapIdsInView: () =>
		new Promise((resolve, reject) => {
			mocks.resolve = resolve;
			mocks.reject = reject;
		}),
}));
vi.mock("sonner", () => ({ toast: { error: mocks.toastError } }));

import {
	type CapSelection,
	useCapSelection,
} from "@/app/(org)/dashboard/caps/components/useCapSelection";

const pageIds = ["a", "b"] as Video.VideoId[];

let selection: CapSelection;
let container: HTMLDivElement;
let root: Root;

function Harness({ page }: { page: number }) {
	selection = useCapSelection({
		page,
		pageIds,
		totalCount: 5,
		view: { type: "personal" },
	});
	return null;
}

function render(page: number) {
	act(() => root.render(createElement(Harness, { page })));
}

beforeEach(() => {
	(
		globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
	).IS_REACT_ACT_ENVIRONMENT = true;
	mocks.resolve = null;
	container = document.createElement("div");
	root = createRoot(container);
	render(1);
});

afterEach(() => {
	act(() => root.unmount());
});

describe("page changes", () => {
	it("clears the selection when the page changes", () => {
		act(() => selection.toggle("a" as Video.VideoId));
		expect(selection.selected).toEqual(["a"]);
		render(2);
		expect(selection.selected).toEqual([]);
	});

	it("keeps the selection while the page stays the same", () => {
		act(() => selection.toggle("a" as Video.VideoId));
		render(1);
		expect(selection.selected).toEqual(["a"]);
	});

	it("ignores a select-all result that resolves after the page changes", async () => {
		act(() => void selection.selectAllMatching());
		render(2);
		await act(async () =>
			mocks.resolve?.({ ids: ["a", "b", "c"], truncated: false }),
		);
		expect(selection.selected).toEqual([]);
		expect(selection.isSelectingAll).toBe(false);
	});

	it("stops waiting for select all when the page changes, and says nothing if it fails later", async () => {
		act(() => void selection.selectAllMatching());
		expect(selection.isSelectingAll).toBe(true);
		render(2);
		expect(selection.isSelectingAll).toBe(false);
		await act(async () => mocks.reject?.(new Error("offline")));
		expect(mocks.toastError).not.toHaveBeenCalled();
	});
});
