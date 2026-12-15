import { buildEnv } from "@cap/env";

export const allowedOrigins = [
	buildEnv.NEXT_PUBLIC_WEB_URL,
	"http://localhost:3001",
	"http://localhost:3000",
	"tauri://localhost",
	"http://tauri.localhost",
	"https://tauri.localhost",
	"https://cap.so",
	"https://www.cap.so",
	"https://cap.link",
	"https://www.cap.link",
];

export function getCorsHeaders(origin: string | null, originalOrigin: string) {
	return {
		"Access-Control-Allow-Origin":
			origin && allowedOrigins.includes(origin)
				? origin
				: allowedOrigins.includes(originalOrigin)
					? originalOrigin
					: "null",
		"Access-Control-Allow-Credentials": "true",
	};
}
