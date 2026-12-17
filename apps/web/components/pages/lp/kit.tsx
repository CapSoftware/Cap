import { classNames } from "@cap/utils/helpers";
import { ArrowUpRight, Github, ShieldCheck, Users } from "lucide-react";
import type { ReactNode } from "react";
import { htMono, htSans, htSerif } from "@/components/pages/HomeTwo/fonts";
import { HeroSky } from "@/components/pages/HomeTwo/HeroSky";
import {
	FADE_CSS,
	POP_CSS,
	Section,
	SectionHead,
	TONES,
} from "@/components/pages/HomeTwo/showcase/layout";
import {
	BAND,
	BODY_TEXT,
	BTN_SECONDARY,
	CREAM,
	grainBg,
	H_HERO,
	SHELL,
} from "@/components/pages/HomeTwo/theme";
import { TRUST_PORTAL_URL } from "./content";
import { DownloadAppLink, StartFreeLink } from "./LpActions";

// Shared building blocks for the paid landing pages under /lp. They are built
// from the home page's own sky, stages and sections so the pages look like
// cap.so, not a separate template.

const RISE_CSS = `
.lp-rise { animation: lp-rise 0.7s cubic-bezier(0.16, 1, 0.3, 1) var(--d, 0s) both; }
@keyframes lp-rise {
	from { opacity: 0; transform: translate3d(0, 14px, 0); }
	to { opacity: 1; transform: none; }
}
.lp-headline, .lp-headline span { line-height: 0.98; }
.lp-tail {
	margin-top: 0.06em;
	font-family: var(--font-ht-serif), Georgia, serif;
	font-style: italic;
	font-weight: 400;
	font-size: 1.06em;
	letter-spacing: -0.025em;
}
@media (prefers-reduced-motion: reduce) { .lp-rise { animation: none; } }
`;

const CARD_RADIUS = "rounded-[24px]";

export const LandingShell = ({ children }: { children: ReactNode }) => (
	<div
		data-header-flat
		className={`${htSans.className} ${htSans.variable} ${htSerif.variable} ${htMono.variable} text-[#111111]`}
		style={grainBg(SHELL)}
	>
		<style>{FADE_CSS + POP_CSS + RISE_CSS}</style>
		<div className="px-2.5 pb-2.5 pt-[68px] sm:px-5 sm:pb-4 lg:px-8 lg:pt-[76px]">
			<div
				className={`${CARD_RADIUS} shadow-[0_0_0_1px_rgba(17,17,17,0.045)]`}
				style={grainBg(CREAM)}
			>
				{children}
			</div>
		</div>
	</div>
);

/** The home page hero's painted sky, with room for the stage under it. */
export const SkyBand = ({
	children,
	footer,
}: {
	children: ReactNode;
	footer?: ReactNode;
}) => (
	<div className={`${CARD_RADIUS} rounded-b-[28px]`} style={grainBg(BAND)}>
		<section className="relative px-5 pb-14 pt-12 sm:pt-14 md:pt-[64px] lg:pb-16">
			<HeroSky />
			<span
				data-header-sentinel
				aria-hidden="true"
				className="pointer-events-none absolute bottom-0 left-0 size-px"
			/>
			<div className="relative">{children}</div>
		</section>
		{footer}
	</div>
);

export const HeroTitle = ({
	line,
	tail,
	className,
}: {
	line: string;
	tail: string;
	className?: string;
}) => (
	<h1
		className={classNames(
			"lp-rise [--d:0.06s]",
			H_HERO,
			"text-balance text-[clamp(40px,5.2vw,72px)]",
			className,
		)}
	>
		<span className="lp-headline block">
			<span className="block">{line}</span>
			<span className="lp-tail block">{tail}</span>
		</span>
	</h1>
);

export const HeroLead = ({
	children,
	className,
}: {
	children: ReactNode;
	className?: string;
}) => (
	<p
		className={classNames(
			"lp-rise [--d:0.14s]",
			BODY_TEXT,
			"mt-7 max-w-[600px] text-balance text-[17px] leading-[1.5] text-[rgba(17,17,17,0.78)] sm:text-[19px]",
			className,
		)}
	>
		{children}
	</p>
);

export const HeroActions = ({
	sourcePage,
	className,
}: {
	sourcePage: string;
	className?: string;
}) => (
	<div
		className={classNames(
			"lp-rise mt-9 flex w-full flex-col items-stretch gap-3 [--d:0.2s] sm:w-auto sm:flex-row sm:items-center",
			className,
		)}
	>
		<StartFreeLink sourcePage={sourcePage} location="hero" />
		<DownloadAppLink sourcePage={sourcePage} location="hero" />
	</div>
);

const PROOF = [
	{ icon: Users, label: "Trusted by 100,000+ users" },
	{ icon: Github, label: "Open source, 26k+ GitHub stars" },
	{ icon: ShieldCheck, label: "SOC 2 Type II, ISO 27001, HIPAA" },
] as const;

export const ProofLine = ({ className }: { className?: string }) => (
	<ul
		aria-label="Why teams trust Cap"
		className={classNames(
			"lp-rise flex flex-wrap gap-x-6 gap-y-2.5 text-[14px] text-[rgba(17,17,17,0.62)] [--d:0.26s]",
			className,
		)}
	>
		{PROOF.map(({ icon: Icon, label }) => (
			<li key={label} className="flex items-center gap-2">
				<Icon
					aria-hidden="true"
					className="size-[15px] text-[rgba(17,17,17,0.5)]"
					strokeWidth={1.8}
				/>
				{label}
			</li>
		))}
	</ul>
);

export const GlassCard = ({
	children,
	className,
	id,
}: {
	children: ReactNode;
	className?: string;
	id?: string;
}) => (
	<div
		id={id}
		className={classNames(
			"scroll-mt-28 rounded-[22px] bg-white/80 p-5 shadow-[0_0_0_1px_rgba(17,17,17,0.06),0_1px_2px_rgba(17,17,17,0.04),0_40px_80px_-40px_rgba(30,58,110,0.35)] backdrop-blur-xl sm:p-6",
			className,
		)}
	>
		{children}
	</div>
);

/** A white band with one line of copy and the primary action. */
export const CtaBand = ({
	title,
	body,
	sourcePage,
	location,
	aside,
}: {
	title: string;
	body: string;
	sourcePage: string;
	location: string;
	aside?: ReactNode;
}) => (
	<section className="px-5 pb-6 pt-2 lg:pb-10">
		<div className="mx-auto flex max-w-[1060px] flex-col items-center gap-6 rounded-[24px] bg-white px-6 py-10 text-center shadow-[0_0_0_1px_rgba(17,17,17,0.06),0_1px_2px_rgba(17,17,17,0.03)] md:flex-row md:justify-between md:px-10 md:text-left">
			<div>
				<h2 className="text-balance text-[clamp(26px,3vw,34px)] font-normal leading-[1.04] tracking-[-0.03em] text-[#111111]">
					{title}
				</h2>
				<p
					className={`${BODY_TEXT} mt-3 max-w-[520px] text-[16.5px] leading-[1.5] text-[rgba(17,17,17,0.72)]`}
				>
					{body}
				</p>
			</div>
			<div className="flex w-full shrink-0 flex-col items-center gap-3 md:w-auto md:items-end">
				<StartFreeLink
					sourcePage={sourcePage}
					location={location}
					className="w-full md:w-auto"
				/>
				{aside}
			</div>
		</div>
	</section>
);

export const TrustLink = () => (
	<div className="-mt-6 flex justify-center px-5 pb-6 lg:-mt-16 lg:pb-10">
		<a
			href={TRUST_PORTAL_URL}
			target="_blank"
			rel="noreferrer"
			className={classNames(BTN_SECONDARY, "gap-2")}
		>
			See our security reports
			<ArrowUpRight className="size-4 text-[rgba(17,17,17,0.45)]" />
		</a>
	</div>
);

export const FinalCta = ({
	title,
	tail,
	body,
	actions,
	footer,
}: {
	title: string;
	tail: string;
	body: string;
	actions: ReactNode;
	footer?: ReactNode;
}) => (
	<section className="mt-10 lg:mt-16">
		<div className="relative overflow-hidden rounded-b-[24px] rounded-t-[28px]">
			<HeroSky className="rounded-b-[24px] rounded-t-[28px]" />
			<div className="relative mx-auto flex max-w-[900px] flex-col items-center px-5 pb-24 pt-20 text-center lg:pb-32 lg:pt-28">
				<h2 className={`${H_HERO} text-balance text-[clamp(40px,5.6vw,72px)]`}>
					<span className="lp-headline block">
						<span className="block">{title}</span>
						<span className="lp-tail block">{tail}</span>
					</span>
				</h2>
				<p
					className={`${BODY_TEXT} mt-7 max-w-[540px] text-balance text-[17px] leading-[1.5] text-[rgba(17,17,17,0.72)] sm:text-[18px]`}
				>
					{body}
				</p>
				<div className="mt-9 flex w-full flex-col items-stretch gap-3 sm:w-auto sm:flex-row sm:items-center">
					{actions}
				</div>
				{footer}
			</div>
		</div>
	</section>
);

export { Section, SectionHead, TONES };
