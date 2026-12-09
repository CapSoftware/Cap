"use client";

import { createContext, useContext } from "react";

/** "system" means no theme cookie: the dashboard follows the OS setting. */
export type ThemePreference = "light" | "dark" | "system";

export const ThemePreferenceContext = createContext<{
	preference: ThemePreference;
	setPreference: (preference: ThemePreference) => void;
}>({
	preference: "system",
	setPreference: () => {},
});

export const useThemePreference = () => useContext(ThemePreferenceContext);
