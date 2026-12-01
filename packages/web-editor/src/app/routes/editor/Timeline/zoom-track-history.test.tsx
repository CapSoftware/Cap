// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from "@tanstack/solid-query";
import { fireEvent } from "@testing-library/dom";
import { createRoot } from "solid-js";
import { createStore } from "solid-js/store";
import { render } from "solid-js/web";
import { afterEach, expect, it } from "vitest";
import { EditorStyleContext } from "../context";
import { createStoreHistory } from "../project-history";
import { TimelineContextProvider } from "./context";
import { ZoomTrack } from "./ZoomTrack";

type Project = {
	timeline: {
		segments: { start: number; end: number; timescale: number }[];
		zoomSegments: { start: number; end: number }[];
	};
};

const disposers: Array<() => void> = [];

// jsdom has no layout, so the track's bounds observer gets an inert one.
globalThis.ResizeObserver ??= class {
	observe() {}
	unobserve() {}
	disconnect() {}
};

afterEach(() => {
	for (const dispose of disposers.splice(0)) dispose();
	document.body.replaceChildren();
});

function editor() {
	return createRoot((dispose) => {
		disposers.push(dispose);
		const [project, setProject] = createStore<Project>({
			timeline: {
				segments: [{ start: 0, end: 10, timescale: 1 }],
				zoomSegments: [],
			},
		});
		const [editorState, setEditorState] = createStore({
			previewTime: 2 as number | null,
			timeline: {
				selection: null,
				hoveredTrack: "zoom" as string | null,
				interactMode: "seek",
				transform: { zoom: 10, position: 0 },
			},
		});
		const history = createStoreHistory(project, setProject);
		const value = {
			project,
			setProject,
			projectHistory: history,
			editorState,
			setEditorState,
			totalDuration: () => 10,
			projectActions: {},
			meta: () => ({ hasRecordedCursorData: false }),
		};
		return { project, history, value };
	});
}

it("adds a zoom dragged across the lane as one undo step", () => {
	const { project, history, value } = editor();
	const container = document.createElement("div");
	document.body.append(container);
	disposers.push(
		render(
			() => (
				<QueryClientProvider client={new QueryClient()}>
					<EditorStyleContext.Provider value={value as never}>
						<TimelineContextProvider
							duration={10}
							secsPerPixel={0.01}
							timelineBounds={{
								top: null,
								left: null,
								bottom: null,
								right: null,
								width: null,
								height: null,
							}}
							renderPosition={0}
							followExtent={0}
						>
							<ZoomTrack
								onDragStateChanged={() => {}}
								handleUpdatePlayhead={() => {}}
							/>
						</TimelineContextProvider>
					</EditorStyleContext.Provider>
				</QueryClientProvider>
			),
			container,
		),
	);

	const lane = container.querySelector("[data-track-root]");
	if (!lane) throw new Error("Zoom lane did not render");
	fireEvent.mouseDown(lane, { button: 0, clientX: 100 });
	for (const clientX of [140, 200, 260, 320, 380]) {
		fireEvent.mouseMove(window, { clientX });
	}
	fireEvent.mouseUp(window, { clientX: 380 });

	expect(project.timeline.zoomSegments).toHaveLength(1);
	expect(project.timeline.zoomSegments[0]?.end).toBeCloseTo(4.8, 5);
	history.undo();
	expect(project.timeline.zoomSegments).toHaveLength(0);
	history.redo();
	expect(project.timeline.zoomSegments[0]?.end).toBeCloseTo(4.8, 5);
});
