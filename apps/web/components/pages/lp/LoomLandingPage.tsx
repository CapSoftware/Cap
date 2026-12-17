import { classNames } from "@cap/utils/helpers";
import {
	ArrowUpRight,
	CloudDownload,
	FileSpreadsheet,
	Import,
	Link2,
	Share2,
} from "lucide-react";
import Link from "next/link";
import { LoomMark } from "@/components/icons/LoomMark";
import { MigratePromoBadge } from "@/components/MigratePromoBadge";
import { Faq } from "@/components/pages/HomeTwo/Faq";
import {
	Badge,
	Panel,
	Section,
	SectionHead,
	TONES,
	toneVars,
} from "@/components/pages/HomeTwo/showcase/layout";
import {
	AiSection,
	InstantSection,
	OwnershipSection,
} from "@/components/pages/HomeTwo/showcase/sections";
import { Testimonials } from "@/components/pages/HomeTwo/Testimonials";
import { BODY_TEXT, BTN_SECONDARY } from "@/components/pages/HomeTwo/theme";
import {
	LoomImportLauncher,
	LoomImportLink,
} from "@/components/pages/seo/LoomImportLauncher";
import { importSteps } from "@/components/pages/seo/migrate-from-loom-content";
import { CAP_PRO, LOOM_BUSINESS, loomFaqs } from "./content";
import {
	CtaBand,
	FinalCta,
	GlassCard,
	HeroActions,
	HeroLead,
	HeroTitle,
	LandingShell,
	ProofLine,
	SkyBand,
	TrustLink,
} from "./kit";
import { StartFreeLink } from "./LpActions";
import { PriceCompare } from "./PriceCompare";

const SOURCE_PAGE = "lp_loom";

const money = (amount: number) =>
	`$${Number.isInteger(amount) ? amount : amount.toFixed(2)}`;

const LINK =
	"text-[#111111] underline decoration-[rgba(17,17,17,0.3)] underline-offset-[5px] transition-colors duration-200 hover:decoration-[#111111]";

const QUOTE_PICKS = [
	"Olivia",
	"Roger Mattos",
	"JoséPablo*",
	"Steven Tey",
	"diana",
	"Rohan",
	"Minimal Nerd",
	"Christopher Sybico",
	"Rohith Gilla",
] as const;

const STEP_ICONS = [Link2, CloudDownload, Share2] as const;

const ImportBox = ({ signedIn }: { signedIn: boolean }) => (
	<GlassCard className="lp-rise mx-auto mt-10 max-w-[1120px] [--d:0.34s] lg:mt-14 lg:p-8">
		<div className="grid items-center gap-6 lg:grid-cols-[minmax(0,0.8fr)_minmax(0,1.2fr)] lg:gap-12">
			<div>
				<p className="flex items-center gap-2.5 text-[19px] font-normal tracking-[-0.02em] text-[#111111]">
					<LoomMark size={18} />
					Paste a Loom link to import it
				</p>
				<p
					className={`${BODY_TEXT} mt-2.5 text-[15.5px] leading-[1.5] text-[rgba(17,17,17,0.68)]`}
				>
					Cap keeps the title and adds a transcript, summary and chapters. Your
					Loom links keep working until you cancel Loom. Loom import is part of
					Cap Pro.
				</p>
			</div>
			<LoomImportLauncher
				signedIn={signedIn}
				sourcePage={SOURCE_PAGE}
				className="max-w-none"
			/>
		</div>
	</GlassCard>
);

const Hero = ({ signedIn }: { signedIn: boolean }) => (
	<SkyBand>
		<div className="mx-auto grid max-w-[1120px] items-center gap-10 lg:grid-cols-[minmax(0,1fr)_minmax(0,430px)] lg:gap-14">
			<div className="flex flex-col items-start">
				<HeroTitle
					line="Switch from Loom."
					tail="Bring your videos with you."
				/>
				<HeroLead>
					Cap records your screen and camera and copies a share link the moment
					you stop. Import your Loom library, keep recordings in storage you
					own, and pay less per seat than Loom Business.
				</HeroLead>
				<p className="lp-rise mt-5 text-[14.5px] leading-[1.5] text-[rgba(17,17,17,0.72)] [--d:0.18s] lg:hidden">
					Cap Pro is {money(CAP_PRO.annualPerMonth)} per user a month, billed
					yearly. Loom Business is {money(LOOM_BUSINESS.yearlyTotal / 12)}.{" "}
					<a href="#pricing" className={LINK}>
						Compare for your team
					</a>
				</p>
				<HeroActions sourcePage={SOURCE_PAGE} />
				<ProofLine className="mt-9" />
			</div>

			<div className="lp-rise flex flex-col items-center gap-4 [--d:0.24s]">
				<PriceCompare
					anchor="pricing"
					className="w-full shadow-[0_0_0_1px_rgba(17,17,17,0.06),0_1px_2px_rgba(17,17,17,0.04),0_40px_80px_-40px_rgba(30,58,110,0.4)]"
				/>
				<div className="hidden sm:block">
					<MigratePromoBadge sourcePage={SOURCE_PAGE} />
				</div>
			</div>
		</div>
		<ImportBox signedIn={signedIn} />
	</SkyBand>
);

const ImportSteps = ({ signedIn }: { signedIn: boolean }) => (
	<Section anchor="import" tone={TONES.instant}>
		<SectionHead
			title="Your Loom library comes with you"
			badge={<Badge icon={<Import />}>Loom import</Badge>}
		>
			Paste one link, or upload a CSV of up to 500 links mapped to teammates and
			spaces. There is nothing to download or re-upload.
		</SectionHead>
		<Panel tone={TONES.instant} className="mt-14">
			<ol className="grid gap-px md:grid-cols-3">
				{importSteps.map((step, index) => {
					const Icon = STEP_ICONS[index] ?? Link2;
					return (
						<li key={step.name} className="relative p-7 lg:p-9">
							<div className="flex items-center gap-3">
								<span
									aria-hidden="true"
									className="grid size-10 place-items-center rounded-[12px] text-white shadow-[inset_0_1px_0_rgba(255,255,255,0.35),inset_0_-1px_0_rgba(0,0,0,0.12),0_8px_20px_-10px_rgba(29,78,216,0.6)]"
									style={{
										background: `linear-gradient(160deg, ${TONES.instant.accent} 0%, ${TONES.instant.ink} 100%)`,
									}}
								>
									<Icon className="size-[18px]" />
								</span>
								<span className="text-[14px] text-[rgba(17,17,17,0.5)]">
									Step {index + 1}
								</span>
							</div>
							<h3 className="mt-6 text-[22px] font-normal leading-[1.15] tracking-[-0.02em] text-[#111111]">
								{step.name}
							</h3>
							<p
								className={`${BODY_TEXT} mt-3 text-[15.5px] leading-[1.55] text-[rgba(17,17,17,0.7)]`}
							>
								{step.text}
							</p>
							{index < importSteps.length - 1 ? (
								<span
									aria-hidden="true"
									className="absolute right-0 top-9 hidden h-[calc(100%-72px)] w-px bg-[#E3E8EE] md:block"
								/>
							) : null}
						</li>
					);
				})}
			</ol>
		</Panel>
		<div className="mt-10 flex flex-col items-center justify-center gap-3 sm:flex-row">
			<StartFreeLink sourcePage={SOURCE_PAGE} location="import_steps" />
			<LoomImportLink
				signedIn={signedIn}
				mode="csv"
				location="import_steps_csv"
				sourcePage={SOURCE_PAGE}
				className={classNames(BTN_SECONDARY, "gap-2")}
			>
				<FileSpreadsheet className="size-4 text-[rgba(17,17,17,0.55)]" />
				Bulk import from a CSV
			</LoomImportLink>
		</div>
	</Section>
);

const TeamMigration = () => (
	<section className="px-5 py-16 lg:py-24" style={toneVars(TONES.platforms)}>
		<div className="mx-auto grid max-w-[1120px] items-center gap-8 rounded-[28px] bg-white p-8 shadow-[0_0_0_1px_rgba(17,17,17,0.06),0_1px_2px_rgba(17,17,17,0.03)] lg:grid-cols-[minmax(0,1fr)_auto] lg:gap-16 lg:p-12">
			<div className="max-w-[600px]">
				<h2 className="text-balance text-[clamp(28px,3.2vw,40px)] font-normal leading-[1.05] tracking-[-0.03em] text-[#111111]">
					Moving a whole team?
				</h2>
				<p
					className={`${BODY_TEXT} mt-4 text-[16.5px] leading-[1.55] text-[rgba(17,17,17,0.68)]`}
				>
					Upload a CSV of up to 500 Loom links mapped to teammate emails and
					spaces, and Cap imports each video for the right owner. Or we run the
					migration with you.
				</p>
			</div>
			<div className="flex flex-col items-stretch gap-3 sm:flex-row lg:flex-col">
				<a
					href="mailto:hello@cap.so?subject=Loom%20team%20migration"
					className={classNames(BTN_SECONDARY, "gap-2")}
				>
					Talk to us about a migration
					<ArrowUpRight className="size-4 text-[rgba(17,17,17,0.45)]" />
				</a>
				<Link href="/docs/migrating-to-cap" className={BTN_SECONDARY}>
					Read the migration guide
				</Link>
			</div>
		</div>
	</section>
);

export const LoomLandingPage = ({ signedIn }: { signedIn: boolean }) => (
	<LandingShell>
		<Hero signedIn={signedIn} />
		<ImportSteps signedIn={signedIn} />
		<InstantSection />
		<CtaBand
			title="Try it with your next recording"
			body="Create a free account, record your screen, and share the link the moment you stop."
			sourcePage={SOURCE_PAGE}
			location="mid_cta"
		/>
		<AiSection />
		<OwnershipSection />
		<TrustLink />
		<Testimonials eyebrow={false} picks={QUOTE_PICKS} />
		<TeamMigration />
		<Faq
			eyebrow={false}
			title="Switching from Loom, answered"
			items={loomFaqs}
		/>
		<FinalCta
			title="Ready to leave Loom?"
			tail="Your videos come too."
			body="Create a free account, paste your first Loom link, and your library starts moving in minutes."
			actions={
				<>
					<StartFreeLink sourcePage={SOURCE_PAGE} location="final_cta" />
					<LoomImportLink
						signedIn={signedIn}
						location="final_cta"
						sourcePage={SOURCE_PAGE}
						className={classNames(BTN_SECONDARY, "gap-2")}
					>
						<LoomMark size={16} />
						Import from Loom
					</LoomImportLink>
				</>
			}
			footer={
				<div className="mt-6 hidden sm:block">
					<MigratePromoBadge sourcePage={SOURCE_PAGE} />
				</div>
			}
		/>
	</LandingShell>
);
