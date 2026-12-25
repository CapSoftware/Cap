import { isOverlayMessage } from "../shared/messages";
import type { OverlayMessage } from "../shared/types";

// Messages the bootstrap content script acknowledged while the overlay module
// was still being fetched. Each message-handling component replays them once on
// mount so the signal that triggered the lazy load (a panel toggle, a webcam
// settings push, a confirm prompt) is not dropped.
let startupMessages: readonly unknown[] = [];

export const setStartupMessages = (messages: readonly unknown[]) => {
	startupMessages = messages;
};

type Countdown = Extract<OverlayMessage, { type: "overlay-countdown" }>;

export const remainingCountdown = (message: Countdown) => {
	const durationMs = Math.min(message.durationMs, message.endsAt - Date.now());
	if (!(durationMs > 0)) return null;
	return {
		durationMs,
		seconds: Math.ceil((durationMs * message.seconds) / message.durationMs),
	};
};

export const scheduleCountdown = (
	message: Countdown,
	onTick: (seconds: number | null) => void,
) => {
	let timer: ReturnType<typeof setTimeout> | undefined;
	const stepMs = message.durationMs / message.seconds;
	const tick = () => {
		const remaining = remainingCountdown(message);
		if (!remaining) {
			onTick(null);
			return;
		}
		onTick(remaining.seconds);
		const nextTickMs = remaining.durationMs - (remaining.seconds - 1) * stepMs;
		timer = setTimeout(tick, Math.max(1, Math.ceil(nextTickMs)));
	};
	tick();
	return () => clearTimeout(timer);
};

export const getStartupCountdown = () => {
	for (let index = startupMessages.length - 1; index >= 0; index--) {
		const message = startupMessages[index];
		if (!isOverlayMessage(message)) continue;
		if (message.type === "overlay-hide") return null;
		if (message.type === "overlay-countdown") return message;
	}
	return null;
};

export const replayStartupMessages = (
	handleMessage: (
		message: unknown,
		sender: chrome.runtime.MessageSender,
		sendResponse: (response?: unknown) => void,
	) => boolean | undefined,
) => {
	for (const message of startupMessages) {
		handleMessage(message, {} as chrome.runtime.MessageSender, () => undefined);
	}
};
