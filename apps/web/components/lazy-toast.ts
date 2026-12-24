import type { toast as sonnerToast } from "sonner";
import { untilLoaded } from "@/lib/until-loaded";

// sonner drops anything sent while no toaster is on the page.
let toasters = 0;
let announce = () => {};
let toasterMounted: Promise<void>;
const expectToaster = () => {
	toasterMounted = new Promise((resolve) => {
		announce = resolve;
	});
};
expectToaster();

export function toasterEffect() {
	toasters++;
	announce();
	return () => {
		toasters--;
		if (toasters === 0) expectToaster();
	};
}

const loadSonner = () => import("sonner");

const lazily =
	<Kind extends "error" | "success" | "info" | "warning" | "promise">(
		kind: Kind,
	) =>
	(...args: Parameters<(typeof sonnerToast)[Kind]>) => {
		void Promise.all([untilLoaded(loadSonner), toasterMounted]).then(
			([{ toast }]) => {
				(toast[kind] as (...args: unknown[]) => unknown)(...args);
			},
		);
	};

/** `toast` for code in a page's first download: sonner loads with the first message. */
export const toast = {
	error: lazily("error"),
	success: lazily("success"),
	info: lazily("info"),
	warning: lazily("warning"),
	promise: lazily("promise"),
};
