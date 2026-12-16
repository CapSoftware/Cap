import { classNames } from "@cap/utils/helpers";
import { ArrowRight } from "lucide-react";
import Link from "next/link";
import { LoomMark } from "@/components/icons/LoomMark";
import { InstantSection } from "@/components/pages/HomeTwo/showcase/sections";
import {
	BAND,
	BODY_TEXT,
	grainBg,
	H_SECTION,
} from "@/components/pages/HomeTwo/theme";
import { teamsFaqs } from "./content";
import {
	FaqList,
	FeatureGrid,
	FinalCta,
	HeaderSentinel,
	HeroActions,
	HeroLead,
	HeroTitle,
	LandingShell,
	LpHeading,
	LpSection,
	ProofRow,
	SecurityBand,
} from "./kit";
import { DownloadAppLink, StartFreeLink } from "./LpActions";
import { PriceCompare } from "./PriceCompare";

const SOURCE_PAGE = "lp_teams";

const LINK =
	"text-[#111111] underline decoration-[rgba(17,17,17,0.3)] underline-offset-[5px] transition-colors duration-200 hover:decoration-[#111111]";

const teamFeatures = [
	{
		title: "Team workspaces",
		body: "One place for your organization's recordings, with members, roles and seats managed together.",
	},
	{
		title: "Shared spaces",
		body: "Group recordings by team, project or customer, so people know where to look.",
	},
	{
		title: "Comments and reactions",
		body: "Teammates reply on the video itself, so feedback stays next to what it is about.",
	},
	{
		title: "Transcripts, summaries and chapters",
		body: "On Cap Pro, every Cap gets a transcript, a summary and chapters, so people find the part they need.",
	},
	{
		title: "Viewer analytics",
		body: "Views, comments and reactions on every Cap, broken down by country, browser and device.",
	},
	{
		title: "Password-protected links",
		body: "Lock a Cap behind a password, keep it to your organization, or share from your own domain on Cap Pro.",
	},
] as const;

const Hero = () => (
	<section className="relative px-5 pb-14 pt-12 sm:pt-16 lg:pb-20 lg:pt-24">
		<HeaderSentinel />
		<div className="mx-auto flex max-w-[900px] flex-col items-center text-center">
			<HeroTitle>Screen recording your whole team will use</HeroTitle>
			<HeroLead className="mx-auto">
				Record your screen and camera, and the link is on your clipboard when
				you stop. Teammates watch in the browser, reply with comments, and find
				answers later.
			</HeroLead>
			<HeroActions sourcePage={SOURCE_PAGE} className="justify-center" />
			<p className="mt-4 text-[13.5px] text-[rgba(17,17,17,0.55)]">
				Free to try. Teams use Cap Pro.{" "}
				<a href="#pricing" className={LINK}>
					See team pricing
				</a>
			</p>
		</div>
	</section>
);

const TeamFeatures = () => (
	<LpSection className="pt-0 lg:pt-0">
		<LpHeading title="Built for how teams share.">
			Recordings, feedback and answers stay in one workspace your whole team can
			search.
		</LpHeading>
		<FeatureGrid items={teamFeatures} />
	</LpSection>
);

const Studio = () => (
	<LpSection className="pt-0 lg:pt-0">
		<div
			className="flex flex-col items-start justify-between gap-8 rounded-[24px] p-8 lg:flex-row lg:items-center lg:p-12"
			style={grainBg(BAND)}
		>
			<LpHeading title="Polish when it matters.">
				Studio Mode records in full quality on your computer, up to 4K at 60
				fps, then opens an editor made for screen recordings, with captions,
				zooms and layouts.
			</LpHeading>
			<DownloadAppLink
				sourcePage={SOURCE_PAGE}
				location="studio"
				className="shrink-0"
			/>
		</div>
	</LpSection>
);

const TeamPricing = () => (
	<LpSection className="pt-0 lg:pt-0">
		<div className="grid items-center gap-10 lg:grid-cols-[minmax(0,1fr)_minmax(0,440px)] lg:gap-16">
			<div>
				<h2
					className={`${H_SECTION} text-balance text-[clamp(32px,3.9vw,48px)]`}
				>
					Team pricing
				</h2>
				<p
					className={`${BODY_TEXT} mt-5 max-w-[520px] text-[16.5px] leading-[1.55] text-[rgba(17,17,17,0.72)] sm:text-[17.5px]`}
				>
					Cap is free to try for personal use. Teams use Cap Pro, priced per
					person who records, monthly or yearly. Teammates who only watch join
					for free.
				</p>
				<div className="mt-8 flex flex-col items-stretch gap-3 sm:flex-row sm:items-center">
					<StartFreeLink sourcePage={SOURCE_PAGE} location="pricing" />
					<Link href="/pricing" className={classNames(LINK, "text-[15px]")}>
						See every plan
					</Link>
				</div>
			</div>
			<PriceCompare anchor="pricing" compareLoom={false} />
		</div>
	</LpSection>
);

const FromLoom = () => (
	<LpSection className="pt-0 lg:pt-0">
		<div className="flex flex-col items-start gap-4 border-y border-[#E1E7EE] py-8 sm:flex-row sm:items-center sm:justify-between">
			<p className="flex items-center gap-2.5 text-[17px] text-[#111111]">
				<LoomMark size={18} />
				Coming from Loom? Bring your videos with you. Import is part of Cap Pro.
			</p>
			<Link
				href="/migrate-from-loom"
				className={classNames(LINK, "inline-flex items-center gap-1.5")}
			>
				Import from Loom
				<ArrowRight className="size-4" />
			</Link>
		</div>
	</LpSection>
);

export const TeamsLandingPage = () => (
	<LandingShell>
		<Hero />
		<ProofRow />
		<InstantSection />
		<TeamFeatures />
		<Studio />
		<SecurityBand />
		<TeamPricing />
		<FromLoom />
		<FaqList title="Questions teams ask" items={teamsFaqs} />
		<FinalCta
			title="Give your team a faster way to explain things"
			body="Create a free account and share your first recording in minutes."
			actions={
				<>
					<StartFreeLink sourcePage={SOURCE_PAGE} location="final_cta" />
					<DownloadAppLink sourcePage={SOURCE_PAGE} location="final_cta" />
				</>
			}
		/>
	</LandingShell>
);
