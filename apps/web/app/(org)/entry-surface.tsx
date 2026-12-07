"use client";

import Cookies from "js-cookie";
import { useEffect } from "react";
import { AppSurface } from "@/components/app-ui/app-surface";

// Sign-in, invite and onboarding follow the app theme. theme-script covers a
// full page load; this covers client-side links from the site, where that
// script never runs. Cleanup only drops "dark", so the next entry page or the
// dashboard sets it again in the same commit and marketing pages stay light.
export function useEntryTheme() {
	useEffect(() => {
		const theme = Cookies.get("theme") === "dark" ? "dark" : "light";
		const body = document.body;
		body.classList.remove("light", "dark");
		body.classList.add(theme);
		return () => {
			body.classList.remove("dark");
		};
	}, []);
}

export function EntrySurface() {
	useEntryTheme();
	return <AppSurface />;
}
