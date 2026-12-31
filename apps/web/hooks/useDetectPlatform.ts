import { useEffect, useState } from "react";

export interface PlatformInfo {
	platform: string | null;
	isIntel: boolean;
	isIOS: boolean;
}

// iPadOS Safari sends a desktop Mac user agent, so touch points are the only
// way to tell an iPad from a Mac.
function detectIOS(userAgent: string): boolean {
	if (/iPhone|iPad|iPod/.test(userAgent)) return true;
	return userAgent.includes("Macintosh") && navigator.maxTouchPoints > 1;
}

function detectArchFromWebGL(): boolean | null {
	try {
		const canvas = document.createElement("canvas");
		const gl = canvas.getContext("webgl2") || canvas.getContext("webgl");

		if (!gl) return null;

		const debugInfo = gl.getExtension("WEBGL_debug_renderer_info");
		if (!debugInfo) return null;

		const renderer = (
			gl.getParameter(debugInfo.UNMASKED_RENDERER_WEBGL) as string
		).toLowerCase();

		if (/apple m\d/i.test(renderer)) return false;

		if (/intel|amd|radeon/i.test(renderer)) return true;

		return null;
	} catch {
		return null;
	}
}

export const useDetectPlatform = (): PlatformInfo => {
	const [platform, setPlatform] = useState<string | null>(null);
	const [isIntel, setIsIntel] = useState(false);
	const [isIOS, setIsIOS] = useState(false);

	useEffect(() => {
		let isMounted = true;
		const detect = async () => {
			if (typeof navigator === "undefined") return;

			const userAgent = navigator.userAgent;

			if (userAgent.includes("Windows")) {
				if (isMounted) setPlatform("windows");
				return;
			}

			// Android user agents say "Linux" too, but a phone or tablet can't run
			// the desktop Linux builds.
			if (userAgent.includes("Android")) {
				if (isMounted) setPlatform("android");
				return;
			}

			if (userAgent.includes("Linux")) {
				if (isMounted) setPlatform("linux");
				return;
			}

			if (isMounted) setPlatform("macos");

			if (detectIOS(userAgent)) {
				if (isMounted) setIsIOS(true);
				return;
			}

			if (!userAgent.includes("Mac")) {
				return;
			}

			const userAgentData = (
				navigator as Navigator & {
					userAgentData?: {
						getHighEntropyValues?: (
							hints: string[],
						) => Promise<{ architecture?: string }>;
					};
				}
			).userAgentData;
			let unknownHint = false;
			if (userAgentData?.getHighEntropyValues) {
				try {
					const uaData = await userAgentData.getHighEntropyValues([
						"architecture",
					]);
					if (!isMounted) return;
					const arch = (uaData.architecture ?? "").trim().toLowerCase();
					if (arch === "arm" || arch === "arm64" || arch === "aarch64") {
						setIsIntel(false);
						return;
					}
					if (
						arch === "x86" ||
						arch === "x86_64" ||
						arch === "x64" ||
						arch === "amd64"
					) {
						setIsIntel(true);
						return;
					}
					unknownHint = true;
				} catch {}
			}

			const webGLResult = detectArchFromWebGL();
			if (webGLResult !== null) {
				if (isMounted) setIsIntel(webGLResult);
				return;
			}

			// The browser hides both the chip and the GPU. The Intel app runs on
			// every Mac, the Apple Silicon one does not.
			if (isMounted) setIsIntel(unknownHint);
		};
		detect();
		return () => {
			isMounted = false;
		};
	}, []);

	return { platform, isIntel, isIOS };
};
