/**
 * Whether a card's Delete acts on the whole selection.
 *
 * It does only when the card is part of it: the dashboard keeps its selection
 * across page changes, so a card on the page you are looking at can be outside
 * a selection made on an earlier page, and deleting it must delete that card
 * and not the ones selected somewhere else.
 */
export function isCapInSelection(
	selected: readonly string[],
	capId: string,
): boolean {
	return selected.includes(capId);
}
