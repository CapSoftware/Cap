"use client";

import { classNames } from "@cap/utils";
import { motion, useReducedMotion } from "motion/react";
import { type KeyboardEvent, useRef } from "react";
import { Tooltip } from "@/components/Tooltip";

export type ShareView = "classic" | "timeline";

const OPTIONS: { value: ShareView; label: string }[] = [
	{ value: "classic", label: "Player" },
	{ value: "timeline", label: "Timeline" },
];

interface ShareViewToggleProps {
	view: ShareView;
	onChange: (view: ShareView) => void;
	disabled?: boolean;
	/** Warms the lazily-loaded timeline chunk before the user commits. */
	prefetch?: () => void;
}

export function ShareViewToggle({
	view,
	onChange,
	disabled = false,
	prefetch,
}: ShareViewToggleProps) {
	const reduceMotion = useReducedMotion() ?? false;
	const buttons = useRef(new Map<ShareView, HTMLButtonElement>());

	const handleKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
		if (disabled) return;
		const step =
			event.key === "ArrowRight" || event.key === "ArrowDown"
				? 1
				: event.key === "ArrowLeft" || event.key === "ArrowUp"
					? -1
					: 0;
		if (step === 0) return;
		// The player seeks on arrow keys at the window level.
		event.preventDefault();
		event.stopPropagation();
		const index = OPTIONS.findIndex((option) => option.value === view);
		const next = OPTIONS[(index + step + OPTIONS.length) % OPTIONS.length];
		if (!next) return;
		buttons.current.get(next.value)?.focus();
		onChange(next.value);
	};

	return (
		<Tooltip content="Switch view" kbd={["T"]}>
			<div
				role="radiogroup"
				aria-label="View"
				aria-keyshortcuts="t"
				onKeyDown={handleKeyDown}
				className="inline-flex items-center gap-0.5 p-0.5 rounded-full border border-app-line bg-app-sunken"
			>
				{OPTIONS.map((option) => {
					const active = option.value === view;
					return (
						// biome-ignore lint/a11y/useSemanticElements: segmented control buttons in an ARIA radiogroup with roving focus.
						<button
							key={option.value}
							ref={(node) => {
								if (node) buttons.current.set(option.value, node);
								else buttons.current.delete(option.value);
							}}
							type="button"
							role="radio"
							aria-checked={active}
							tabIndex={active ? 0 : -1}
							disabled={disabled}
							onClick={() => {
								if (active) return;
								onChange(option.value);
							}}
							onPointerEnter={prefetch}
							onFocus={prefetch}
							className={classNames(
								"relative inline-flex items-center px-3 h-7 rounded-full font-medium transition-colors duration-150 text-ui focus-ring max-sm:h-9 [@media(pointer:coarse)]:h-10",
								disabled ? "opacity-50 cursor-not-allowed" : "cursor-pointer",
								active ? "text-fg-1" : "text-fg-2 hover:text-fg-1",
							)}
						>
							{active && (
								<motion.span
									layoutId="share-view-thumb"
									aria-hidden
									className="absolute inset-0 rounded-full border bg-app-surface border-app-line shadow-app-xs"
									transition={
										reduceMotion
											? { duration: 0 }
											: { duration: 0.2, ease: [0.23, 1, 0.32, 1] }
									}
								/>
							)}
							<span className="relative z-10">{option.label}</span>
						</button>
					);
				})}
			</div>
		</Tooltip>
	);
}
