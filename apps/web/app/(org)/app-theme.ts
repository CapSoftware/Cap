import Cookies from "js-cookie";
import type { ITheme } from "./dashboard/DashboardContext";
import type { ThemePreference } from "./dashboard/theme-preference";

export function readThemePreference(): ThemePreference {
	const stored = Cookies.get("theme");
	return stored === "light" || stored === "dark" ? stored : "system";
}

function setThemeColor(theme: ITheme) {
	document
		.querySelector("meta[name=theme-color]")
		?.setAttribute("content", theme === "dark" ? "#111111" : "#ffffff");
}

export function applyBodyTheme(theme: ITheme) {
	document.body.classList.remove("light", "dark");
	document.body.classList.add(theme);
	setThemeColor(theme);
}

export function clearBodyTheme() {
	document.body.classList.remove("dark");
	setThemeColor("light");
}

export function followSystemTheme(apply: (theme: ITheme) => void) {
	const query = window.matchMedia?.("(prefers-color-scheme: dark)");
	const sync = () => apply(query?.matches ? "dark" : "light");
	sync();
	query?.addEventListener("change", sync);
	return () => query?.removeEventListener("change", sync);
}
