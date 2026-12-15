import { type ClassValue, clsx } from "clsx";
import { twMerge } from "tailwind-merge";

export function classNames(...inputs: ClassValue[]) {
	return twMerge(clsx(inputs));
}

export const CAP_LOGO_URL =
	"https://raw.githubusercontent.com/CapSoftware/cap/main/apps/desktop-gpui/icons/Square310x310Logo.png";

export const isUserPro = async () => {
	if (typeof navigator !== "undefined" && typeof window !== "undefined") {
		return window.localStorage.getItem("pro") || false;
	}

	return false;
};

export const getProgressCircleConfig = () => {
	const radius = 8;
	const circumference = 2 * Math.PI * radius;

	return { radius, circumference };
};

export const calculateStrokeDashoffset = (
	progress: number,
	circumference: number,
) => {
	return circumference - (progress / 100) * circumference;
};

export function isEmailAllowedByRestriction(
	email: string,
	restriction: string,
): boolean {
	const entries = restriction
		.split(",")
		.map((e) => e.trim().toLowerCase())
		.filter(Boolean);

	if (entries.length === 0) return true;

	const lowerEmail = email.toLowerCase();

	return entries.some((entry) => {
		if (entry.includes("@")) {
			return lowerEmail === entry;
		}
		return lowerEmail.endsWith(`@${entry}`);
	});
}
