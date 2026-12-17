import { createLucideIcon } from "lucide-react";

export const SpacesIcon = createLucideIcon("Spaces", [
	["rect", { x: "3", y: "3", width: "7", height: "7", rx: "2", key: "a" }],
	[
		"circle",
		{
			cx: "17.5",
			cy: "6.5",
			r: "3.5",
			fill: "currentColor",
			fillOpacity: "0.22",
			key: "lens",
		},
	],
	["rect", { x: "3", y: "14", width: "7", height: "7", rx: "2", key: "b" }],
	["rect", { x: "14", y: "14", width: "7", height: "7", rx: "2", key: "c" }],
]);
