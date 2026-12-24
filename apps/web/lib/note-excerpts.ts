type NoteCard = {
	id: string;
	ownerId: string;
	isNote: boolean;
	noteExcerpt: string | null;
};

// A card shows the start of a note only to people who can open the note.
export async function readableNoteExcerpts(
	cards: readonly NoteCard[],
	viewerId: string,
): Promise<(card: NoteCard) => string | null> {
	const others = cards.filter(
		(card) => card.isNote && card.noteExcerpt && card.ownerId !== viewerId,
	);
	const readable =
		others.length > 0
			? await import("./note-view-access").then(({ viewableNoteIds }) =>
					viewableNoteIds(others.map((card) => card.id)),
				)
			: new Set<string>();
	return (card) =>
		card.ownerId === viewerId || readable.has(card.id)
			? card.noteExcerpt
			: null;
}
