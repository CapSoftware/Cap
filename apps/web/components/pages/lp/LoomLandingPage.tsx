import { classNames } from "@cap/utils/helpers";
import { ArrowUpRight } from "lucide-react";
import Link from "next/link";
import { LoomMark } from "@/components/icons/LoomMark";
import {
	BAND,
	BODY_TEXT,
	BTN_SECONDARY,
	grainBg,
} from "@/components/pages/HomeTwo/theme";
import {
	LoomImportLauncher,
	LoomImportLink,
} from "@/components/pages/seo/LoomImportLauncher";
import { importSteps } from "@/components/pages/seo/migrate-from-loom-content";
import { CAP_PRO, LOOM_BUSINESS, loomFaqs } from "./content";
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
import { StartFreeLink } from "./LpActions";
import { PriceCompare } from "./PriceCompare";

const SOURCE_PAGE = "lp_loom";

const money = (amount: number) =>
	`$${Number.isInteger(amount) ? amount : amount.toFixed(2)}`;

const LINK =
	"text-[#111111] underline decoration-[rgba(17,17,17,0.3)] underline-offset-[5px] transition-colors duration-200 hover:decoration-[#111111]";

const workflow = [
	{
		title: "The link is copied when you stop",
		body: "Record your screen and camera. Cap uploads while you talk, so the share link is ready the moment you finish.",
	},
	{
		title: "Viewers need no account",
		body: "Anyone with the link watches in the browser. Teammates who only watch join your workspace for free.",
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

const Hero = ({ signedIn }: { signedIn: boolean }) => (
	<section className="relative px-5 pb-14 pt-12 sm:pt-16 lg:pb-20 lg:pt-20">
		<HeaderSentinel />
		<div className="mx-auto grid max-w-[1200px] items-center gap-12 lg:grid-cols-[minmax(0,1fr)_minmax(0,440px)] lg:gap-16">
			<div className="flex flex-col items-start">
				<HeroTitle className="max-w-[640px]">
					Switch from Loom. Bring your videos with you.
				</HeroTitle>
				<HeroLead>
					Cap records your screen and camera and copies a share link the moment
					you stop. Import your Loom library, keep recordings in storage you
					own, and pay less per seat than Loom Business.
				</HeroLead>
				<p className="mt-5 text-[14.5px] leading-[1.5] text-[rgba(17,17,17,0.72)] lg:hidden">
					Cap Pro is {money(CAP_PRO.annualPerMonth)} per user a month, billed
					yearly. Loom Business is {money(LOOM_BUSINESS.yearlyTotal / 12)}.{" "}
					<a href="#pricing" className={LINK}>
						Compare for your team
					</a>
				</p>
				<HeroActions sourcePage={SOURCE_PAGE} />

				<p className="mt-10 flex items-center gap-2 text-[15px] font-medium text-[#111111]">
					<LoomMark size={16} />
					Paste a Loom link to import it
				</p>
				<LoomImportLauncher
					signedIn={signedIn}
					sourcePage={SOURCE_PAGE}
					className="mt-3"
				/>
				<p className="mt-3 text-[13.5px] leading-[1.55] text-[rgba(17,17,17,0.55)]">
					Loom import is part of Cap Pro.
				</p>
			</div>

			<PriceCompare anchor="pricing" />
		</div>
	</section>
);

const ImportSteps = () => (
	<LpSection>
		<LpHeading title="Your Loom library comes with you.">
			Paste one link, or upload a CSV of up to 500 links mapped to teammates and
			spaces. Cap keeps each title and adds a transcript, summary and chapters.
			Loom import is part of Cap Pro.
		</LpHeading>
		<ol className="mt-12 grid gap-4 md:grid-cols-3">
			{importSteps.map((step, index) => (
				<li
					key={step.name}
					className="flex flex-col rounded-[20px] p-7"
					style={grainBg(BAND)}
				>
					<span className="text-[13.5px] text-[rgba(17,17,17,0.5)]">
						Step {index + 1}
					</span>
					<h3 className="mt-5 text-[20px] font-normal leading-[1.2] tracking-[-0.02em] text-[#111111]">
						{step.name}
					</h3>
					<p
						className={`${BODY_TEXT} mt-3 text-[15.5px] leading-[1.5] text-[rgba(17,17,17,0.72)]`}
					>
						{step.text}
					</p>
				</li>
			))}
		</ol>
	</LpSection>
);

const Workflow = () => (
	<LpSection className="pt-0 lg:pt-0">
		<LpHeading title="Same workflow, fewer limits.">
			Record, share and get feedback the way your team already does.
		</LpHeading>
		<FeatureGrid items={workflow} />
	</LpSection>
);

const TeamMigration = () => (
	<LpSection className="pt-0 lg:pt-0">
		<LpHeading title="Moving a whole team?">
			Upload a CSV of up to 500 Loom links mapped to teammate emails and spaces,
			and Cap imports each video for the right owner. Or we run the migration
			with you.
		</LpHeading>
		<div className="mt-8 flex flex-col items-stretch gap-3 sm:flex-row sm:items-center">
			<Link href="/docs/migrating-to-cap" className={BTN_SECONDARY}>
				Read the migration guide
			</Link>
			<a
				href="mailto:hello@cap.so?subject=Loom%20team%20migration"
				className={classNames(BTN_SECONDARY, "gap-2")}
			>
				Talk to us about a managed migration
				<ArrowUpRight className="size-4 text-[rgba(17,17,17,0.45)]" />
			</a>
		</div>
		<p className="mt-6 text-[14px] text-[rgba(17,17,17,0.6)]">
			Want the full breakdown?{" "}
			<Link href="/loom-alternative" className={LINK}>
				Compare Cap and Loom
			</Link>
			.
		</p>
	</LpSection>
);

export const LoomLandingPage = ({ signedIn }: { signedIn: boolean }) => (
	<LandingShell>
		<Hero signedIn={signedIn} />
		<ProofRow />
		<ImportSteps />
		<Workflow />
		<SecurityBand />
		<TeamMigration />
		<FaqList title="Switching from Loom, answered" items={loomFaqs} />
		<FinalCta
			title="Ready to leave Loom behind?"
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
		/>
	</LandingShell>
);
