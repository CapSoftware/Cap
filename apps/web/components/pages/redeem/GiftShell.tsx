"use client";

import { classNames } from "@cap/utils/helpers";
import { Check, Copy } from "lucide-react";
import {
	type ReactNode,
	useCallback,
	useEffect,
	useRef,
	useState,
} from "react";
import { htMono, htSans, htSerif } from "@/components/pages/HomeTwo/fonts";
import { HeroSky } from "@/components/pages/HomeTwo/HeroSky";
import {
	BAND,
	BODY_TEXT,
	CREAM,
	grainBg,
	H_HERO,
	SHELL,
} from "@/components/pages/HomeTwo/theme";

export const NOTE = "text-[13.5px] leading-[1.5] text-[rgba(17,17,17,0.55)]";

export const useCopied = () => {
	const [copied, setCopied] = useState<string | null>(null);
	const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
	useEffect(
		() => () => {
			if (timer.current) clearTimeout(timer.current);
		},
		[],
	);
	const copy = useCallback(async (id: string, text: string) => {
		try {
			await navigator.clipboard.writeText(text);
		} catch {
			return;
		}
		setCopied(id);
		if (timer.current) clearTimeout(timer.current);
		timer.current = setTimeout(() => setCopied(null), 1800);
	}, []);
	return { copied, copy };
};

export const CopyButton = ({
	label,
	copiedLabel = "Copied",
	active,
	onClick,
}: {
	label: string;
	copiedLabel?: string;
	active: boolean;
	onClick: () => void;
}) => (
	<button
		type="button"
		onClick={onClick}
		className="inline-flex h-9 shrink-0 items-center gap-1.5 rounded-[9px] border border-[#D3DCE6] bg-white px-3 text-[13.5px] font-medium text-[#111111] transition-colors duration-200 hover:bg-[#EDF1F6] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#111111] focus-visible:ring-offset-2"
	>
		{active ? (
			<Check className="size-3.5 text-[#3F9974]" strokeWidth={2.5} />
		) : (
			<Copy className="size-3.5" strokeWidth={2} />
		)}
		<span aria-live="polite">{active ? copiedLabel : label}</span>
	</button>
);

export const Panel = ({
	children,
	className,
}: {
	children: ReactNode;
	className?: string;
}) => (
	<div
		className={classNames(
			"rounded-[22px] bg-white p-5 shadow-[0_0_0_1px_rgba(17,17,17,0.06),0_24px_48px_-32px_rgba(17,17,17,0.28)] sm:p-7",
			className,
		)}
	>
		{children}
	</div>
);

export const GiftShell = ({
	title,
	body,
	wide = false,
	card,
	children,
}: {
	title: string;
	body: string;
	wide?: boolean;
	card: ReactNode;
	children: ReactNode;
}) => (
	<div
		data-header-flat
		className={`overflow-x-clip ${htSans.className} ${htSans.variable} ${htSerif.variable} ${htMono.variable} text-[#111111]`}
		style={grainBg(SHELL)}
	>
		<div className="px-2.5 pb-2.5 pt-[68px] sm:px-4 sm:pb-4 lg:pt-[76px]">
			<div
				className="rounded-[24px] shadow-[0_0_0_1px_rgba(17,17,17,0.045)]"
				style={grainBg(CREAM)}
			>
				<div className="rounded-[24px] rounded-b-[28px]" style={grainBg(BAND)}>
					<section className="relative px-5 pb-[168px] pt-12 sm:pb-[196px] sm:pt-14 lg:pt-[60px]">
						<HeroSky className="rounded-[24px] rounded-b-[28px]" />
						<div
							data-rd-boot
							className="relative mx-auto flex min-h-[148px] max-w-[720px] flex-col items-center text-center sm:min-h-[168px]"
							aria-live="polite"
						>
							<h1
								className={`${H_HERO} text-balance text-[clamp(38px,5.4vw,68px)]`}
							>
								{title}
							</h1>
							<p
								className={`${BODY_TEXT} mt-5 max-w-[520px] text-balance text-[16.5px] leading-[1.5] text-[rgba(17,17,17,0.78)] sm:text-[18.5px]`}
							>
								{body}
							</p>
							<span
								data-header-sentinel
								aria-hidden="true"
								className="pointer-events-none absolute bottom-0 left-0 size-px"
							/>
						</div>
					</section>
				</div>

				<section className="relative -mt-[132px] px-4 pb-20 sm:-mt-[156px] sm:px-5 lg:pb-28">
					<div
						className={classNames(
							"mx-auto",
							wide ? "max-w-[600px]" : "max-w-[440px]",
						)}
					>
						<div className="mx-auto max-w-[440px]">{card}</div>
						<div data-rd-boot className="mt-8 sm:mt-10">
							{children}
						</div>
					</div>
				</section>
			</div>
		</div>
	</div>
);
