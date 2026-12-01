// @vitest-environment jsdom

import { createRoot } from "solid-js";
import { createStore } from "solid-js/store";
import { afterEach, describe, expect, it } from "vitest";
import { createStoreHistory } from "../project-history";
import { startHistoryDrag } from "./drag-history";

type Project = { zooms: { start: number; end: number }[] };

const disposers: Array<() => void> = [];

afterEach(() => {
	for (const dispose of disposers.splice(0)) dispose();
});

function setup() {
	return createRoot((dispose) => {
		disposers.push(dispose);
		const [project, setProject] = createStore<Project>({ zooms: [] });
		const history = createStoreHistory(project, setProject);
		return { project, setProject, history };
	});
}

function dragZoom(
	{ setProject, history }: ReturnType<typeof setup>,
	release: () => void,
) {
	startHistoryDrag(history, {
		move: (event) =>
			setProject("zooms", 0, { start: 0, end: 1 + event.clientX / 100 }),
		end: () => {},
	});
	setProject("zooms", [{ start: 0, end: 1 }]);
	for (const clientX of [20, 60, 120, 200]) {
		window.dispatchEvent(new MouseEvent("mousemove", { clientX }));
	}
	release();
}

describe("timeline drags in undo history", () => {
	it("undoes a whole drag in one step", () => {
		const editor = setup();
		dragZoom(editor, () => window.dispatchEvent(new MouseEvent("mouseup")));
		expect(editor.project.zooms).toEqual([{ start: 0, end: 3 }]);
		editor.history.undo();
		expect(editor.project.zooms).toEqual([]);
	});

	it("ends the drag when the window loses focus mid-drag", () => {
		const editor = setup();
		dragZoom(editor, () => window.dispatchEvent(new FocusEvent("blur")));
		expect(editor.history.isPaused()).toBe(false);
		editor.history.undo();
		expect(editor.project.zooms).toEqual([]);
		editor.setProject("zooms", [{ start: 5, end: 6 }]);
		editor.history.undo();
		expect(editor.project.zooms).toEqual([]);
	});

	it("stops following the mouse once the drag has ended", () => {
		const editor = setup();
		dragZoom(editor, () => window.dispatchEvent(new MouseEvent("mouseup")));
		window.dispatchEvent(new MouseEvent("mousemove", { clientX: 900 }));
		expect(editor.project.zooms).toEqual([{ start: 0, end: 3 }]);
	});
});
