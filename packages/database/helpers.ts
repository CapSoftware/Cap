import { customAlphabet } from "nanoid";

export const nanoIdLength = 15;
export const nanoIdLongLength = 30;

export const nanoId = customAlphabet(
	"0123456789abcdefghjkmnpqrstvwxyz",
	nanoIdLength,
);

export const nanoIdLong = customAlphabet(
	"0123456789abcdefghjkmnpqrstvwxyz",
	nanoIdLongLength,
);

export const nanoIdToken = customAlphabet(
	"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz",
	32,
);

export type VideoMetadata = {
	resolution: string;
	framerate: string;
};

const placeholderNames = new Set(["your", "yourname", "null", "undefined"]);

export function isPlaceholderName(value: string | null | undefined) {
	const first = value?.trim().split(/\s+/)[0]?.toLowerCase() ?? "";
	return !first || placeholderNames.has(first);
}

export function greetingFirstName(name: string | null | undefined) {
	return isPlaceholderName(name) ? "" : (name?.trim().split(/\s+/)[0] ?? "");
}
