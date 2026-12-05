export interface ReactionBurst {
	emoji: string;
	/** Who reacted, shown under the emoji as it rises. */
	name: string;
}

type Listener = (burst: ReactionBurst) => void;

const listeners = new Set<Listener>();

/**
 * The reaction bar and the layer over the video live in different subtrees,
 * and a tap should not re-render either of them. A module-level set is all
 * the wiring that needs.
 */
export function emitReaction(burst: ReactionBurst) {
	for (const listener of listeners) listener(burst);
}

export function subscribeReactions(listener: Listener) {
	listeners.add(listener);
	return () => {
		listeners.delete(listener);
	};
}
