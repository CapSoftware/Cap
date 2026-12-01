import { createEventListenerMap } from "@solid-primitives/event-listener";
import { createRoot } from "solid-js";

// A drag is one undo step: history stays paused from the press until the
// button is released or the window loses focus mid-drag.
export function startHistoryDrag(
	history: { pause: () => () => void },
	handlers: { move: (event: MouseEvent) => void; end: () => void },
) {
	const resume = history.pause();
	createRoot((dispose) => {
		let ended = false;
		const end = () => {
			if (ended) return;
			ended = true;
			dispose();
			handlers.end();
			resume();
		};
		createEventListenerMap(window, {
			mousemove: handlers.move,
			mouseup: end,
			blur: end,
		});
	});
}
