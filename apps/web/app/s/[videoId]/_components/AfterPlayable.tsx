"use client";

import { usePathname } from "next/navigation";
import { type ComponentType, useEffect, useState } from "react";
import { useCurrentUser } from "@/app/Layout/AuthContext";
import { whenPlayable } from "./when-playable";

const PARTS = [
	() => import("@/components/SonnerToastProvider").then((m) => m.SonnerToaster),
	// Nothing on the page reads the client session; this keeps the cookie fresh.
	() => import("@/app/Layout/providers").then((m) => m.SessionProvider),
];

/**
 * What a signed-out viewer needs once the video is up, but not before. Members
 * get it at once: they have controls that answer with a toast.
 */
export function AfterPlayable() {
	const isMember = useCurrentUser() !== null;
	const isEditor = usePathname()?.endsWith("/edit") ?? false;
	const [parts, setParts] = useState<ComponentType[]>([]);

	useEffect(() => {
		let active = true;
		const load = () => {
			// The page works without either, so a failed download stays quiet
			// instead of reaching the error page.
			for (const importPart of PARTS)
				importPart().then(
					(Part) => active && setParts((loaded) => [...loaded, Part]),
					() => {},
				);
		};
		if (isMember || isEditor) load();
		else void whenPlayable().then(() => active && load());
		return () => {
			active = false;
		};
	}, [isMember, isEditor]);

	return parts.map((Part, index) => (
		// biome-ignore lint/suspicious/noArrayIndexKey: parts are only ever added
		<Part key={index} />
	));
}
