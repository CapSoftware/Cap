"use client";

import { X } from "lucide-react";
import {
	type FormEvent,
	type ReactNode,
	useEffect,
	useRef,
	useState,
} from "react";
import { flushSync } from "react-dom";
import type { ModeTheme } from "@/components/pages/HomeTwo/theme";

export const amountText = (value: number) =>
	Number.isInteger(value) ? `${value}` : value.toFixed(2);

export const amountFormat = (value: number) => {
	const digits = Number.isInteger(value) ? 0 : 2;
	return { minimumFractionDigits: digits, maximumFractionDigits: digits };
};

export const TotalWithCode = ({
	theme,
	code,
	percentOff,
	applied,
	available,
	disabled,
	onSubmit,
	onRemove,
	children,
}: {
	theme: ModeTheme;
	code: string;
	percentOff: number;
	applied: boolean;
	available: boolean;
	disabled?: boolean;
	// Whether the code was taken, which closes the entry.
	onSubmit: (code: string) => boolean;
	onRemove: () => void;
	children: ReactNode;
}) => {
	const [entering, setEntering] = useState(false);
	const [draft, setDraft] = useState("");
	const input = useRef<HTMLInputElement>(null);
	const toggle = useRef<HTMLButtonElement>(null);
	const refocusToggle = useRef(false);

	useEffect(() => {
		if (entering) {
			input.current?.focus();
		} else if (refocusToggle.current) {
			refocusToggle.current = false;
			toggle.current?.focus();
		}
	}, [entering]);

	const close = () => {
		refocusToggle.current = true;
		setEntering(false);
	};

	const submit = (event: FormEvent) => {
		event.preventDefault();
		if (!draft.trim()) {
			close();
			return;
		}
		if (!onSubmit(draft)) return;
		close();
		setDraft("");
	};

	if (entering && available) {
		return (
			<form onSubmit={submit} className="-my-1 flex items-center gap-1.5">
				<input
					ref={input}
					value={draft}
					onChange={(event) => setDraft(event.target.value)}
					onKeyDown={(event) => {
						if (event.key === "Escape") close();
					}}
					aria-label="Promo code"
					placeholder="Promo code"
					autoCapitalize="characters"
					autoComplete="off"
					spellCheck={false}
					maxLength={40}
					disabled={disabled}
					className="h-8 min-w-0 flex-1 rounded-full border border-[#DDE4EB] bg-white px-3 text-[13px] uppercase text-[#111111] placeholder:normal-case placeholder:text-[rgba(17,17,17,0.4)] focus-visible:border-[#111111] focus-visible:outline-none"
				/>
				<button
					type="submit"
					disabled={disabled}
					className="h-8 shrink-0 rounded-full bg-[#EDF1F6] px-3 text-[13px] font-medium text-[#111111] transition-colors duration-200 hover:bg-[#DCE4EC] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#111111]"
				>
					Apply
				</button>
			</form>
		);
	}

	return (
		<div className="flex h-6 items-center justify-between gap-x-2 whitespace-nowrap text-[14px] text-[rgba(17,17,17,0.6)]">
			<span className="flex items-center gap-2">
				Total
				{applied ? (
					<span
						className="flex items-center gap-1 rounded-full py-[3px] pl-2 pr-1 text-[12px] font-medium leading-none"
						style={{ background: theme.chip, color: theme.glyph }}
					>
						{percentOff}% off
						<button
							ref={toggle}
							type="button"
							disabled={disabled}
							onClick={() => {
								flushSync(onRemove);
								toggle.current?.focus();
							}}
							aria-label={`Remove ${code}`}
							className="grid size-4 place-items-center rounded-full transition-colors duration-200 hover:bg-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#111111]"
						>
							<X className="size-3" strokeWidth={2.25} />
						</button>
					</span>
				) : available ? (
					<button
						ref={toggle}
						type="button"
						disabled={disabled}
						onClick={() => setEntering(true)}
						className="text-[13px] text-[rgba(17,17,17,0.5)] underline decoration-[rgba(17,17,17,0.25)] underline-offset-[3px] transition-colors duration-200 hover:text-[#111111] hover:decoration-[#111111] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#111111] focus-visible:ring-offset-2 focus-visible:ring-offset-white"
					>
						Add code
					</button>
				) : null}
			</span>
			<span>{children}</span>
		</div>
	);
};
