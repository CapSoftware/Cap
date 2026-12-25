"use client";

import { LogoBadge } from "@cap/ui";
import { classNames } from "@cap/utils/helpers";
import { useEffect, useRef, useState } from "react";
import { MODE_THEME, MONO } from "@/components/pages/HomeTwo/theme";
import { useReducedMotion } from "@/components/pages/HomeTwo/visibility";
import { LICENSE_KEY_LENGTH, type LicenseDuration } from "@/lib/license-redeem";
import { GiftCard } from "./GiftCard";

const SCRAMBLE = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const SCRAMBLE_LEAD_MS = 260;
const SCRAMBLE_STEP_MS = 22;

const scrambled = (target: string, elapsed: number) =>
	Array.from(target, (char, index) =>
		elapsed >= SCRAMBLE_LEAD_MS + index * SCRAMBLE_STEP_MS
			? char
			: SCRAMBLE[Math.floor(Math.random() * SCRAMBLE.length)],
	).join("");

// The key settles left to right out of noise the first time it is shown, so
// the reveal reads as the license being written onto the card.
const useSettledKey = (licenseKey: string | null, animate: boolean) => {
	const [shown, setShown] = useState(licenseKey);
	const settled = useRef<string | null>(null);

	useEffect(() => {
		if (!licenseKey || !animate || settled.current === licenseKey) {
			settled.current = licenseKey;
			setShown(licenseKey);
			return;
		}
		settled.current = licenseKey;
		const total = SCRAMBLE_LEAD_MS + licenseKey.length * SCRAMBLE_STEP_MS;
		const start = performance.now();
		let frame = 0;
		const tick = (now: number) => {
			const elapsed = now - start;
			if (elapsed >= total) {
				setShown(licenseKey);
				return;
			}
			setShown(scrambled(licenseKey, elapsed));
			frame = requestAnimationFrame(tick);
		};
		frame = requestAnimationFrame(tick);
		return () => cancelAnimationFrame(frame);
	}, [licenseKey, animate]);

	return shown;
};

const MASKED_KEY = "•".repeat(LICENSE_KEY_LENGTH);

const DURATION_LABEL: Record<LicenseDuration, string> = {
	lifetime: "Lifetime",
	yearly: "1 year",
};

export const LicenseCard = ({
	wrapped,
	count = 1,
	licenseKey,
	owner,
	duration,
	className,
}: {
	wrapped: boolean;
	count?: number;
	licenseKey: string | null;
	owner: string | null;
	duration: LicenseDuration | null;
	className?: string;
}) => {
	const reducedMotion = useReducedMotion();
	const shownKey = useSettledKey(wrapped ? null : licenseKey, !reducedMotion);

	return (
		<GiftCard
			wrapped={wrapped}
			count={count}
			theme={MODE_THEME.screenshot}
			className={className}
		>
			<div className="flex items-center justify-between gap-3">
				<span className="flex items-center gap-2.5">
					<LogoBadge className="size-7 shrink-0" />
					<span className="text-[15px] font-medium leading-none tracking-[-0.01em] text-[#111111]">
						Desktop License
					</span>
				</span>
				{duration ? (
					<span className="rounded-full bg-white/70 px-2.5 py-[6px] text-[12px] font-medium leading-none tracking-[-0.01em] text-[#2C7A5B] shadow-[0_0_0_1px_rgba(63,153,116,0.18)]">
						{DURATION_LABEL[duration]}
					</span>
				) : null}
			</div>

			{count > 1 ? (
				<p className="text-[26px] font-medium leading-none tracking-[-0.02em] text-[#111111] min-[380px]:text-[30px]">
					{count} licenses
				</p>
			) : (
				<p
					aria-hidden="true"
					className={classNames(
						MONO,
						"select-all whitespace-nowrap text-[12.5px] leading-none text-[#111111] min-[380px]:text-[15px] sm:text-[17px]",
						shownKey ? "" : "text-[rgba(17,17,17,0.34)]",
					)}
				>
					{shownKey ?? MASKED_KEY}
				</p>
			)}

			<div className="flex items-end justify-between gap-3">
				<span className="min-w-0">
					<span className="block text-[12.5px] leading-none text-[rgba(17,17,17,0.5)]">
						Licensed to
					</span>
					<span className="mt-1.5 block truncate text-[14.5px] leading-tight text-[#111111]">
						{owner ?? "You, in a moment"}
					</span>
				</span>
				<span className="shrink-0 text-[12.5px] leading-none text-[rgba(17,17,17,0.5)]">
					Cap.so
				</span>
			</div>
		</GiftCard>
	);
};
