"use client";

import { type ComponentType, useEffect, useState } from "react";
import { useCurrentUser } from "@/app/Layout/AuthContext";
import { whenPlayable } from "./when-playable";

const PARTS = {
	toaster: () =>
		import("@/components/SonnerToastProvider").then((m) => m.SonnerToaster),
	// Nothing on the page reads the client session; this keeps the cookie fresh.
	session: () =>
		import("@/app/Layout/providers").then((m) => m.SessionProvider),
};

/**
 * What a signed-out viewer needs once the video is up, but not before. Members
 * get it at once: they have controls that answer with a toast.
 */
export function AfterPlayable() {
	const isMember = useCurrentUser() !== null;
	const [parts, setParts] = useState<Record<string, ComponentType>>({});

	useEffect(() => {
		let active = true;
		const load = () => {
			// The page works without either, so a failed download stays quiet
			// instead of reaching the error page.
			for (const [name, importPart] of Object.entries(PARTS))
				importPart().then(
					(Part) =>
						active && setParts((loaded) => ({ ...loaded, [name]: Part })),
					() => {},
				);
		};
		if (isMember) load();
		else void whenPlayable().then(() => active && load());
		return () => {
			active = false;
		};
	}, [isMember]);

	return Object.entries(parts).map(([name, Part]) => <Part key={name} />);
}
