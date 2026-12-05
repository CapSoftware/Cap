export interface ReactionBurst {
	emoji: string;
	name: string;
	/** Viewport x of the button that sent it, so it launches from there. */
	originX?: number;
}

type Listener = (burst: ReactionBurst) => void;

const listeners = new Set<Listener>();

// A module-level set, so a tap reaches the video layer without re-rendering
// the bar or the page between them.
export function emitReaction(burst: ReactionBurst) {
	for (const listener of listeners) listener(burst);
}

export function subscribeReactions(listener: Listener) {
	listeners.add(listener);
	return () => {
		listeners.delete(listener);
	};
}
