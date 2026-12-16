import { classNames } from "@cap/utils/helpers";
import { ArrowUpRight } from "lucide-react";
import type { ReactNode } from "react";
import { htMono, htSans, htSerif } from "@/components/pages/HomeTwo/fonts";
import { FADE_CSS, POP_CSS } from "@/components/pages/HomeTwo/showcase/layout";
import {
	BAND,
	BODY_TEXT,
	BTN_SECONDARY,
	CREAM,
	grainBg,
	H_HERO,
	H_SECTION,
	SHELL,
} from "@/components/pages/HomeTwo/theme";
import { type Faq, proofItems, TRUST_PORTAL_URL } from "./content";
import { DownloadAppLink, StartFreeLink } from "./LpActions";

// Shared building blocks for the paid landing pages under /lp. They use the
// home page theme so the pages look like the rest of cap.so.

export const LandingShell = ({ children }: { children: ReactNode }) => (
	<div
		data-header-flat
		className={`${htSans.className} ${htSans.variable} ${htSerif.variable} ${htMono.variable} text-[#111111]`}
		style={grainBg(SHELL)}
	>
		<style>{FADE_CSS + POP_CSS}</style>
		<div className="px-2.5 pb-2.5 pt-[68px] sm:px-4 sm:pb-4 lg:pt-[76px]">
			<div
				className="rounded-[24px] shadow-[0_0_0_1px_rgba(17,17,17,0.045)]"
				style={grainBg(CREAM)}
			>
				{children}
			</div>
		</div>
	</div>
);

export const HeaderSentinel = () => (
	<span
		data-header-sentinel
		aria-hidden="true"
		className="pointer-events-none absolute bottom-0 left-0 size-px"
	/>
);

export const HeroTitle = ({
	children,
	className,
}: {
	children: ReactNode;
	className?: string;
}) => (
	<h1
		className={classNames(
			H_HERO,
			"text-balance text-[clamp(38px,5vw,64px)]",
			className,
		)}
	>
		{children}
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
			BODY_TEXT,
			"mt-6 max-w-[580px] text-balance text-[16.5px] leading-[1.5] text-[rgba(17,17,17,0.78)] sm:text-[18.5px]",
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
			"mt-8 flex w-full flex-col items-stretch gap-3 sm:w-auto sm:flex-row sm:items-center",
			className,
		)}
	>
		<StartFreeLink sourcePage={sourcePage} location="hero" />
		<DownloadAppLink sourcePage={sourcePage} location="hero" />
	</div>
);

export const ProofRow = () => (
	<section aria-label="Why teams trust Cap" className="px-5">
		<ul className="mx-auto flex max-w-[1200px] flex-wrap justify-center gap-x-7 gap-y-3 border-y border-[#E1E7EE] py-6 text-[14.5px] text-[rgba(17,17,17,0.72)]">
			{proofItems.map((item) => (
				<li key={item} className="flex items-center gap-2">
					<span
						aria-hidden="true"
						className="size-1.5 rounded-full bg-[#8DBCF0]"
					/>
					{item}
				</li>
			))}
		</ul>
	</section>
);

export const LpSection = ({
	id,
	className,
	children,
}: {
	id?: string;
	className?: string;
	children: ReactNode;
}) => (
	<section
		id={id}
		className={classNames("scroll-mt-24 px-5 py-20 lg:py-28", className)}
	>
		<div className="mx-auto max-w-[1120px]">{children}</div>
	</section>
);

export const LpHeading = ({
	title,
	children,
	className,
}: {
	title: ReactNode;
	children?: ReactNode;
	className?: string;
}) => (
	<div className={classNames("max-w-[680px]", className)}>
		<h2 className={`${H_SECTION} text-balance text-[clamp(32px,3.9vw,48px)]`}>
			{title}
		</h2>
		{children ? (
			<p
				className={`${BODY_TEXT} mt-5 text-[16.5px] leading-[1.55] text-[rgba(17,17,17,0.72)] sm:text-[17.5px]`}
			>
				{children}
			</p>
		) : null}
	</div>
);

export type FeatureCard = { title: string; body: string };

export const FeatureGrid = ({
	items,
	className,
}: {
	items: readonly FeatureCard[];
	className?: string;
}) => (
	<ul
		className={classNames(
			"mt-12 grid gap-4 sm:grid-cols-2 lg:grid-cols-3",
			className,
		)}
	>
		{items.map((item) => (
			<li
				key={item.title}
				className="flex flex-col rounded-[20px] p-7"
				style={grainBg(BAND)}
			>
				<h3 className="text-[20px] font-normal leading-[1.2] tracking-[-0.02em] text-[#111111]">
					{item.title}
				</h3>
				<p
					className={`${BODY_TEXT} mt-3 text-[15.5px] leading-[1.5] text-[rgba(17,17,17,0.72)]`}
				>
					{item.body}
				</p>
			</li>
		))}
	</ul>
);

export const FaqList = ({ title, items }: { title: string; items: Faq[] }) => (
	<LpSection className="pt-0 lg:pt-0">
		<div className="grid gap-12 lg:grid-cols-[minmax(0,340px)_minmax(0,1fr)] lg:gap-20">
			<div className="lg:sticky lg:top-28 lg:self-start">
				<h2
					className={`${H_SECTION} text-balance text-[clamp(32px,3.9vw,48px)]`}
				>
					{title}
				</h2>
				<p
					className={`${BODY_TEXT} mt-5 max-w-[320px] text-[16px] leading-[1.5] text-[rgba(17,17,17,0.72)]`}
				>
					Something else? Mail{" "}
					<a
						href="mailto:hello@cap.so"
						className="underline decoration-[rgba(17,17,17,0.3)] underline-offset-[5px] transition-colors duration-200 hover:decoration-[#111111]"
					>
						hello@cap.so
					</a>{" "}
					and a human answers.
				</p>
			</div>
			<div>
				{items.map((item) => (
					<details
						key={item.question}
						className="group border-t border-[#E1E7EE] last:border-b"
					>
						<summary className="flex cursor-pointer list-none items-center justify-between gap-6 py-6 text-left text-[17px] font-normal tracking-[-0.02em] text-[rgba(17,17,17,0.75)] transition-colors duration-200 hover:text-[#111111] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#111111] group-open:text-[#111111] lg:text-[19px] [&::-webkit-details-marker]:hidden">
							{item.question}
							<span
								aria-hidden="true"
								className="relative grid size-8 shrink-0 place-items-center rounded-full bg-[#E7EDF3] transition-colors duration-200 group-hover:bg-[#DCE4EC]"
							>
								<span className="absolute h-[1.5px] w-3 rounded-full bg-[#111111]" />
								<span className="absolute h-3 w-[1.5px] rounded-full bg-[#111111] transition-transform duration-200 group-open:scale-y-0" />
							</span>
						</summary>
						<p
							className={`${BODY_TEXT} max-w-[640px] pb-7 pr-10 text-[15.5px] leading-[1.6] text-[rgba(17,17,17,0.72)]`}
						>
							{item.answer}
						</p>
					</details>
				))}
			</div>
		</div>
	</LpSection>
);

export const FinalCta = ({
	title,
	body,
	actions,
}: {
	title: string;
	body: string;
	actions: ReactNode;
}) => (
	<section className="px-5 pb-20 lg:pb-28">
		<div
			className="mx-auto flex max-w-[1200px] flex-col items-center rounded-[24px] px-6 py-16 text-center lg:py-20"
			style={grainBg(BAND)}
		>
			<h2
				className={`${H_HERO} max-w-[720px] text-balance text-[clamp(34px,5vw,58px)]`}
			>
				{title}
			</h2>
			<p
				className={`${BODY_TEXT} mt-6 max-w-[520px] text-balance text-[16.5px] leading-[1.5] text-[rgba(17,17,17,0.78)]`}
			>
				{body}
			</p>
			<div className="mt-9 flex w-full flex-col items-stretch gap-3 sm:w-auto sm:flex-row sm:items-center">
				{actions}
			</div>
		</div>
	</section>
);

export const SecurityBand = () => (
	<LpSection className="pt-0 lg:pt-0">
		<div
			className="flex flex-col items-start justify-between gap-8 rounded-[24px] p-8 lg:flex-row lg:items-center lg:p-12"
			style={grainBg(BAND)}
		>
			<LpHeading title="Security your IT team will ask about.">
				Cap is SOC 2 Type II and ISO 27001 audited, and a BAA is available for
				HIPAA. Keep recordings on Cap Cloud, in your own S3 bucket, or self-host
				the whole platform. The code is open source, so your security team can
				read it.
			</LpHeading>
			<a
				href={TRUST_PORTAL_URL}
				target="_blank"
				rel="noreferrer"
				className={classNames(BTN_SECONDARY, "shrink-0 gap-2")}
			>
				Visit the trust portal
				<ArrowUpRight className="size-4 text-[rgba(17,17,17,0.45)]" />
			</a>
		</div>
	</LpSection>
);
