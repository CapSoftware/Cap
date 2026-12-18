"use client";

import { useCallback, useSyncExternalStore } from "react";

// Whether the viewport is at least `px` wide. The server render assumes it is,
// so desktop, the common case, hydrates without a second layout.
export function useMinWidth(px: number) {
	const query = `(min-width: ${px}px)`;
	const subscribe = useCallback(
		(onChange: () => void) => {
			const list = window.matchMedia(query);
			list.addEventListener("change", onChange);
			return () => list.removeEventListener("change", onChange);
		},
		[query],
	);
	return useSyncExternalStore(
		subscribe,
		() => window.matchMedia(query).matches,
		() => true,
	);
}
