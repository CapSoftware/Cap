"use client";

import { getGlassEngine } from "./liquid-glass/engine";
import { createMorph } from "./liquid-glass/glass-popup";

export { GlassBadge } from "./liquid-glass/glass-badge";
export { GlassLayer } from "./liquid-glass/glass-layer";
export {
	GlassPopupAnchor,
	GlassPopupSurface,
} from "./liquid-glass/glass-popup";

export function canDrawGlass() {
	return Boolean(getGlassEngine());
}

export function createMenuGlass(side: "right" | "top" | "bottom") {
	const popup = createMorph(
		false,
		side === "right" ? "grow" : "stretch",
		side === "top" ? "bottom" : "top",
	);
	popup.setTempo("quick");
	return popup;
}
