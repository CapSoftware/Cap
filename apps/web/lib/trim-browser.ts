type Browser = Pick<Navigator, "userAgent" | "maxTouchPoints"> & {
	userAgentData?: { brands: readonly { brand: string }[] };
};

export function trimBrowser({
	userAgent,
	maxTouchPoints,
	userAgentData,
}: Browser) {
	if (
		!userAgent.includes("Macintosh") ||
		maxTouchPoints > 0 ||
		/Mobile|Android|iPad|iPhone/.test(userAgent)
	)
		return null;
	if (/ Firefox\/[\d.]+$/.test(userAgent)) return "firefox";
	if (
		/ Chrome\/[\d.]+ Safari\/[\d.]+$/.test(userAgent) &&
		userAgentData?.brands.some(({ brand }) => brand === "Google Chrome")
	)
		return "chrome";
	if (/ Version\/[\d.]+ Safari\/[\d.]+$/.test(userAgent)) return "safari";
	return null;
}
