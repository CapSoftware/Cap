"use client";

import { useLayoutEffect } from "react";
import { AppSurface } from "@/components/app-ui/app-surface";
import {
	applyBodyTheme,
	clearBodyTheme,
	followSystemTheme,
	readThemePreference,
} from "./app-theme";

// Sign-in, invite and onboarding follow the app theme. theme-script covers a
// full page load; this covers client-side links from the site, where that
// script never runs. Cleanup only drops "dark", so the next entry page or the
// dashboard sets it again in the same commit and marketing pages stay light.
export function useEntryTheme() {
	useLayoutEffect(() => {
		const preference = readThemePreference();
		if (preference !== "system") {
			applyBodyTheme(preference);
			return clearBodyTheme;
		}
		const unsubscribe = followSystemTheme(applyBodyTheme);
		return () => {
			unsubscribe();
			clearBodyTheme();
		};
	}, []);
}

export function EntrySurface() {
	useEntryTheme();
	return <AppSurface />;
}
