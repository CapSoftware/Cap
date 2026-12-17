"use client";

import { useEffect, useState } from "react";

type GlassKit = typeof import("./glass-kit");

export function useLiquidGlass() {
	const [glass, setGlass] = useState<GlassKit | null>(null);

	useEffect(() => {
		if (
			!window.matchMedia ||
			!window.WebGL2RenderingContext ||
			!window.IntersectionObserver ||
			!window.ResizeObserver
		)
			return;
		const plain = window.matchMedia(
			"(prefers-reduced-motion: reduce), (prefers-reduced-transparency: reduce), (prefers-contrast: more), (forced-colors: active)",
		);
		let current = true;
		function update() {
			if (plain.matches) {
				setGlass(null);
				return;
			}
			import("./glass-kit")
				.then((kit) => {
					if (current && !plain.matches && kit.canDrawGlass()) setGlass(kit);
				})
				.catch(() => {});
		}
		plain.addEventListener("change", update);
		update();
		return () => {
			current = false;
			plain.removeEventListener("change", update);
		};
	}, []);

	return glass;
}
