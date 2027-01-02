import { classNames } from "@cap/utils/helpers";
import {
	ArrowRight,
	ChartNoAxesColumn,
	Code,
	Eye,
	FolderOpen,
	Globe,
	Lock,
	MessageSquare,
	ScrollText,
	Tag,
	UsersRound,
} from "lucide-react";
import Link from "next/link";
import { LoomMark } from "@/components/icons/LoomMark";
import { StudioIcon } from "@/components/pages/HomePage/modeIcons";
import { Faq } from "@/components/pages/HomeTwo/Faq";
import { INSTANT_COPY } from "@/components/pages/HomeTwo/showcase/copy";
import {
	Badge,
	Details,
	Panel,
	Section,
	SectionHead,
	StageFeatures,
	TONES,
	toneVars,
} from "@/components/pages/HomeTwo/showcase/layout";
import {
	AiSection,
	NotesSection,
	OwnershipSection,
} from "@/components/pages/HomeTwo/showcase/sections";
import { Stage } from "@/components/pages/HomeTwo/showcase/stage";
import { Testimonials } from "@/components/pages/HomeTwo/Testimonials";
import {
	BODY_TEXT,
	H_SECTION,
	MODE_THEME,
	meshStyle,
} from "@/components/pages/HomeTwo/theme";
import { teamsFaqs } from "./content";
import {
	CtaBand,
	FinalCta,
	HeroActions,
	HeroLead,
	HeroTitle,
	LandingShell,
	ProofLine,
	SkyBand,
	TrustLink,
} from "./kit";
import { DownloadAppLink, StartFreeLink } from "./LpActions";
import { PriceCompare } from "./PriceCompare";

const SOURCE_PAGE = "lp_teams";

const LINK =
	"text-[#111111] underline decoration-[rgba(17,17,17,0.3)] underline-offset-[5px] transition-colors duration-200 hover:decoration-[#111111]";

const QUOTE_PICKS = [
	"Rohan",
	"Steven Tey",
	"Rohith Gilla",
	"Olivia",
	"Bilal Budhani",
	"Roger Mattos",
	"Jay Ghiya",
	"Christopher Sybico",
	"Omar McAdam",
] as const;

const Hero = () => (
	<SkyBand>
		<div className="mx-auto flex max-w-[1020px] flex-col items-center text-center">
			<HeroTitle
				line="Screen recording"
				tail="your whole team will use."
				className="max-w-[16ch] sm:max-w-none"
			/>
			<HeroLead className="mx-auto">
				Record your screen and camera, and the link is on your clipboard when
				you stop. Teammates watch in the browser, comment on the exact second,
				and find answers later.
			</HeroLead>
			<HeroActions sourcePage={SOURCE_PAGE} className="justify-center" />
			<p className="lp-rise mt-5 text-[14px] text-[rgba(17,17,17,0.6)] [--d:0.24s]">
				Free to try. Teams use Cap Pro.{" "}
				<a href="#pricing" className={LINK}>
					See team pricing
				</a>
			</p>
			<ProofLine className="mt-7 justify-center" />
		</div>
		<div
			className="lp-rise mx-auto mt-12 max-w-[1120px] [--d:0.32s] lg:mt-16"
			style={toneVars(TONES.instant)}
		>
			<Stage name="instant" canvas={{ w: 1040, h: 600 }} tone={TONES.instant} />
			<StageFeatures items={INSTANT_COPY} />
		</div>
	</SkyBand>
);

const TeamFeatures = () => (
	<Section anchor="teams" tone={TONES.instant}>
		<SectionHead
			title="Built for how teams share"
			badge={<Badge icon={<UsersRound />}>Cap for teams</Badge>}
		>
			Recordings, feedback and answers stay in one workspace your whole team can
			search.
		</SectionHead>
		<Details
			className="mt-14"
			items={[
				{
					lead: "Team workspaces.",
					icon: <UsersRound />,
					body: "One place for your organization's recordings, with members, roles and seats managed together.",
				},
				{
					lead: "Shared spaces.",
					icon: <FolderOpen />,
					body: "Group recordings by team, project or customer, so people know where to look.",
				},
				{
					lead: "Viewers need no account.",
					icon: <Eye />,
					body: "Anyone with the link watches in the browser, and viewers never need a seat.",
				},
				{
					lead: "Timestamped comments.",
					icon: <MessageSquare />,
					body: "Feedback lands on the second it is about, with emoji reactions on the share page.",
				},
				{
					lead: "Transcripts, summaries and chapters.",
					icon: <ScrollText />,
					body: "On Cap Pro, every Cap gets them automatically, so people find the part they need.",
				},
				{
					lead: "Viewer analytics.",
					icon: <ChartNoAxesColumn />,
					body: "Views, comments and reactions on every Cap, by country, browser and device.",
				},
				{
					lead: "Password protected links.",
					icon: <Lock />,
					body: "Lock a Cap behind a password, keep it to your organization, or make it public.",
				},
				{
					lead: "Custom domains.",
					icon: <Globe />,
					body: "Share from cap.yourcompany.com instead of Cap.so on Cap Pro.",
				},
				{
					lead: "Embed anywhere.",
					icon: <Code />,
					body: "Drop a Cap into docs, a help center, or your site with an embed code.",
				},
			]}
		/>
	</Section>
);

const Studio = () => (
	<section className="px-5 pb-6 pt-2 lg:pb-10" style={toneVars(TONES.studio)}>
		<div
			className="mx-auto max-w-[1120px] overflow-hidden rounded-[28px] p-2.5"
			style={meshStyle(MODE_THEME.studio)}
		>
			<div className="flex flex-col items-start justify-between gap-8 rounded-[20px] bg-white/85 p-8 backdrop-blur-xl lg:flex-row lg:items-center lg:p-12">
				<div className="max-w-[620px]">
					<Badge icon={<StudioIcon />}>Studio Mode</Badge>
					<h2 className="mt-6 text-balance text-[clamp(28px,3.2vw,40px)] font-normal leading-[1.05] tracking-[-0.03em] text-[#111111]">
						Polish it when it matters
					</h2>
					<p
						className={`${BODY_TEXT} mt-4 text-[16.5px] leading-[1.55] text-[rgba(17,17,17,0.68)]`}
					>
						For demos, onboarding and training videos, Studio Mode records in
						full quality on your computer, up to 4K at 60fps, then opens an
						editor with zooms, layouts and captions.
					</p>
				</div>
				<DownloadAppLink
					sourcePage={SOURCE_PAGE}
					location="studio"
					className="shrink-0"
				/>
			</div>
		</div>
	</section>
);

const TeamPricing = () => (
	<Section anchor="team-pricing" tone={TONES.instant}>
		<Panel tone={TONES.instant} className="p-6 sm:p-10 lg:p-14">
			<div className="grid items-center gap-10 lg:grid-cols-[minmax(0,1fr)_minmax(0,440px)] lg:gap-16">
				<div>
					<Badge icon={<Tag />}>Team pricing</Badge>
					<h2
						className={`${H_SECTION} mt-6 text-balance text-[clamp(34px,4.2vw,52px)] leading-[1.02]`}
					>
						Pay for the people who record
					</h2>
					<p
						className={`${BODY_TEXT} mt-5 max-w-[480px] text-[17px] leading-[1.55] text-[rgba(17,17,17,0.68)]`}
					>
						Cap is free to try for personal use. Teams use Cap Pro, priced per
						person who records, monthly or yearly.
					</p>
					<div className="mt-8 flex flex-col items-stretch gap-4 sm:flex-row sm:items-center">
						<StartFreeLink sourcePage={SOURCE_PAGE} location="pricing" />
						<Link
							href="/pricing"
							className={classNames(LINK, "text-center text-[15px]")}
						>
							See every plan
						</Link>
					</div>
				</div>
				<PriceCompare anchor="pricing" compareLoom={false} />
			</div>
		</Panel>
	</Section>
);

const FromLoom = () => (
	<section className="px-5 pb-6">
		<div className="mx-auto flex max-w-[1120px] flex-col items-start justify-between gap-6 rounded-[24px] bg-white p-8 shadow-[0_0_0_1px_rgba(17,17,17,0.06),0_1px_2px_rgba(17,17,17,0.03)] md:flex-row md:items-center lg:px-12">
			<div>
				<p className="flex items-center gap-2.5 text-[clamp(22px,2.4vw,28px)] font-normal leading-[1.15] tracking-[-0.02em] text-[#111111]">
					<LoomMark size={20} />
					Coming from Loom?
				</p>
				<p
					className={`${BODY_TEXT} mt-2.5 max-w-[560px] text-[16px] leading-[1.5] text-[rgba(17,17,17,0.68)]`}
				>
					Paste a link or upload a CSV and Cap brings each video over with its
					title, a transcript and chapters. Loom import is part of Cap Pro.
				</p>
			</div>
			<Link
				href="/migrate-from-loom"
				className={classNames(LINK, "inline-flex items-center gap-1.5")}
			>
				Import from Loom
				<ArrowRight className="size-4" />
			</Link>
		</div>
	</section>
);

export const TeamsLandingPage = () => (
	<LandingShell>
		<Hero />
		<TeamFeatures />
		<Studio />
		<AiSection />
		<NotesSection />
		<CtaBand
			title="Try it with your team this week"
			body="Create a free account, record your first update, and share the link the moment you stop."
			sourcePage={SOURCE_PAGE}
			location="mid_cta"
		/>
		<OwnershipSection />
		<TrustLink />
		<Testimonials eyebrow={false} picks={QUOTE_PICKS} />
		<TeamPricing />
		<FromLoom />
		<Faq eyebrow={false} title="Questions teams ask" items={teamsFaqs} />
		<FinalCta
			title="Give your team"
			tail="a faster way to explain."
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
