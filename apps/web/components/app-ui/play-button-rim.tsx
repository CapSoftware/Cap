"use client";

import "./player-glass.css";
import { useMemo } from "react";
import { useLiquidGlass } from "./use-liquid-glass";

export function PlayButtonRim({ color }: { color?: string }) {
	const glass = useLiquidGlass();
	const optics = useMemo(
		() => ({
			tintColor: color,
			mirror: 0.55,
			shadow: 0.82,
			inner: 0.57,
			bendDepth: 0.6,
			bendCurve: 3.4,
			bevel: 0.7,
			rim: 1.14,
			dispersion: 0.1,
		}),
		[color],
	);
	if (!glass) return null;
	return (
		<glass.GlassLayer
			backdrop='[data-slot="media-player"], [data-share-stage], [data-brand-preview]'
			except=".cap-play-disc"
			tint={0.81}
			blur={1.5}
			pull={false}
			optics={optics}
		/>
	);
}
