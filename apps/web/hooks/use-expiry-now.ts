"use client";

import { useEffect, useState } from "react";

const EXPIRY_CLOCK_TICK_MS = 15_000;

const listeners = new Set<() => void>();
let timer: ReturnType<typeof setInterval> | null = null;
let sharedNow = Date.now();

function subscribeExpiryClock(listener: () => void) {
	listeners.add(listener);
	if (timer === null) {
		sharedNow = Date.now();
		timer = setInterval(() => {
			sharedNow = Date.now();
			for (const notify of listeners) notify();
		}, EXPIRY_CLOCK_TICK_MS);
	}
	return () => {
		listeners.delete(listener);
		if (listeners.size === 0 && timer !== null) {
			clearInterval(timer);
			timer = null;
		}
	};
}

export function useExpiryNow(active: boolean): Date | undefined {
	const [nowMs, setNowMs] = useState<number | null>(null);

	useEffect(() => {
		if (!active) {
			setNowMs(null);
			return;
		}
		setNowMs(Date.now());
		return subscribeExpiryClock(() => {
			setNowMs(sharedNow);
		});
	}, [active]);

	return nowMs === null ? undefined : new Date(nowMs);
}
