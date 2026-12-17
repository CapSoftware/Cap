"use client";

import { GlassLayer } from "./glass-layer";

const badgeOptics = {
	tintColor: "#0662c6",
	shadow: 0.32,
	inner: 0.65,
	mirror: 0.35,
};

export function GlassBadge({
	children,
	className,
}: {
	children: string;
	className: string;
}) {
	return (
		<span className={className} data-glass-host="">
			<GlassLayer
				trigger="[role=menuitem]"
				backdrop="[data-glass-popup]"
				tint={0.92}
				pull={false}
				optics={badgeOptics}
			/>
			{children}
		</span>
	);
}
