const CONFETTI_COLORS = ["#8FDCBB", "#8FC1F7", "#F5BE85", "#B9A5F2", "#FFFFFF"];

export const fireConfetti = async (card: HTMLElement | null) => {
	if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
	const { default: confetti } = await import("canvas-confetti");
	const rect = card?.getBoundingClientRect();
	const origin = rect
		? {
				x: (rect.left + rect.width / 2) / window.innerWidth,
				y: (rect.top + rect.height / 2) / window.innerHeight,
			}
		: { x: 0.5, y: 0.4 };
	const burst = {
		origin,
		colors: CONFETTI_COLORS,
		disableForReducedMotion: true,
		scalar: 0.9,
		ticks: 170,
	};
	confetti({ ...burst, particleCount: 60, spread: 70, startVelocity: 36 });
	confetti({
		...burst,
		particleCount: 40,
		spread: 120,
		startVelocity: 24,
		decay: 0.92,
	});
};
