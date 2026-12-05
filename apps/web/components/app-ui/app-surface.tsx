"use client";

import { useEffect } from "react";

// Dialogs, menus and popovers portal into <body>, outside the page's own
// [data-app-surface] wrapper, so the app theme has to reach body too.
export function AppSurface() {
	useEffect(() => {
		document.body.setAttribute("data-app-surface", "");
		return () => document.body.removeAttribute("data-app-surface");
	}, []);
	return null;
}
