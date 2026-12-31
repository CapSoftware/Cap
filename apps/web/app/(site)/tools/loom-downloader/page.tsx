import type { Metadata } from "next";
import Link from "next/link";
import { LoomDownloader } from "@/components/tools/LoomDownloader";
import { ToolsPageTemplate } from "@/components/tools/ToolsPageTemplate";
import type { ToolPageContent } from "@/components/tools/types";
import { PRICING } from "@/data/pricing";
import { ogImageUrl } from "@/lib/og/url";
import { createBreadcrumbSchema } from "@/utils/web-schema";

const ogImage = ogImageUrl({
	title: "Download Loom videos",
	tag: "Tools",
});

export const metadata: Metadata = {
	title: "Loom video downloader: download Loom videos | Cap",
	description:
		"Download a Loom video from its share link. Cap is an open source screen recorder with instant share links, and Cap Pro can import Loom videos into Cap.",
	keywords: [
		"loom video downloader",
		"download loom video",
		"loom downloader",
		"save loom video",
		"loom video download free",
		"loom to mp4",
		"download loom recording",
		"loom video saver",
		"free loom downloader",
		"loom download tool",
		"import loom videos",
		"loom video importer",
		"migrate from loom",
		"loom to cap migration",
		"loom alternative",
		"switch from loom",
	],
	openGraph: {
		title: "Loom video downloader: download Loom videos | Cap",
		description:
			"Download a Loom video from its share link. Cap is an open source screen recorder with instant share links, and Cap Pro can import Loom videos into Cap.",
		url: "https://cap.so/tools/loom-downloader",
		siteName: "Cap",
		type: "website",
		images: [
			{
				url: ogImage,
				width: 1200,
				height: 630,
				alt: "Download Loom videos",
			},
		],
	},
	twitter: {
		card: "summary_large_image",
		title: "Loom video downloader: download Loom videos | Cap",
		description:
			"Download a Loom video from its share link. Cap is an open source screen recorder with instant share links, and Cap Pro can import Loom videos into Cap.",
		images: [ogImage],
	},
	alternates: {
		canonical: "https://cap.so/tools/loom-downloader",
	},
};

const pageContent: ToolPageContent = {
	title: "Loom Video Downloader",
	description:
		"Download any public Loom video as an MP4 — or skip the one-by-one downloads and migrate your whole Loom library to Cap with 20% off using code MIGRATE20.",
	featuresTitle: "Download Loom videos, then move your whole library to Cap",
	featuresDescription:
		"Cap's Loom downloader is free, fast, and requires zero setup. When you're ready to leave Loom for good, Cap Pro's built-in <a href=\"/migrate-from-loom\">Loom video importer</a> moves your entire workspace in one click.",
	features: [
		{
			title: "Instant Downloads",
			description:
				"Paste a Loom link and get your MP4 in seconds. No waiting, no queues, no processing delays.",
		},
		{
			title: "No Account Required",
			description:
				"No signup, no login, no email. Just paste your Loom URL and download the video immediately.",
		},
		{
			title: "100% Free to Download",
			description:
				"Completely free with no limits on downloads. Save as many Loom videos as you need — then switch to Cap to stop paying Loom's $18/user/month.",
		},
		{
			title: "Import Your Whole Loom Library",
			description:
				'Cap Pro includes a built-in <a href="/loom-alternative">Loom video importer</a> that transfers every Loom video you\'ve recorded — titles, transcripts, and chapters included — without manual re-uploads.',
		},
		{
			title: "Half the Price of Loom",
			description: `Cap Pro starts from just $${PRICING.pro.annualPerMonth}/user/month vs Loom's $18/user/month. Use code <strong>MIGRATE20</strong> at checkout for an extra 20% off your first year.`,
		},
		{
			title: "Open Source & Privacy-First",
			description:
				'Cap is the <a href="/">open source Loom alternative</a>. Bring your own S3 bucket, connect your own domain, and own 100% of your video data.',
		},
	],
	faqs: [
		{
			question: "How do I download a Loom video?",
			answer:
				'Paste the Loom video URL into the input above and click "Download Video". The MP4 file will start downloading automatically. You can find Loom URLs by clicking the share button on any Loom video.',
		},
		{
			question: "Is this Loom video downloader free?",
			answer:
				"Yes, 100% free with no limits. There's no signup required, no premium tier, and no cap on the number of videos you can download.",
		},
		{
			question: "What is MIGRATE20 and how do I use it?",
			answer:
				'<strong>MIGRATE20</strong> is a 20% discount code for new Cap Pro subscribers who are switching from Loom. Just apply it at <a href="/pricing">checkout on the pricing page</a> to take 20% off your first year of Cap Pro — including the built-in Loom video importer.',
		},
		{
			question: "Can I import all my Loom videos into Cap at once?",
			answer:
				'Yes. Cap Pro\'s built-in <a href="/loom-alternative">Loom video importer</a> connects to your Loom workspace and transfers every video in one go — titles, transcripts, chapters, and all — without you having to download and re-upload anything manually.',
		},
		{
			question: "Why migrate from Loom to Cap?",
			answer: `Cap is the open source Loom alternative built for teams that care about data ownership and price. You get unlimited cloud storage, instant shareable links, AI captions, custom domains, and your own S3 bucket — all from $${PRICING.pro.annualPerMonth}/user/month vs Loom's $18/user/month. Use MIGRATE20 for an additional 20% off.`,
		},
		{
			question: "Can I download private Loom videos?",
			answer:
				"No, this tool only works with publicly accessible Loom videos. If a video requires a password or is set to private, you'll need to ask the video creator to make it public or share the download directly.",
		},
		{
			question: "What video format are downloads in?",
			answer:
				"All Loom videos are downloaded in MP4 format, which is compatible with virtually every device, media player, and video editor.",
		},
		{
			question: "Do you store my downloaded videos?",
			answer:
				"No. The free downloader resolves public Loom videos in your browser and saves the MP4 to your device. Cap Pro's Loom importer uses Cap's server-side import pipeline when you choose to migrate videos into your Cap workspace.",
		},
		{
			question: "What is Cap?",
			answer:
				'Cap is the <a href="/">open source alternative to Loom</a>. It\'s a privacy-focused screen recorder that lets you record, edit, and share videos instantly — with unlimited storage, custom domains, and a built-in Loom video importer. <a href="/download">Download Cap for free</a>.',
		},
	],
	cta: {
		title: "Ready to leave Loom for good?",
		description:
			"Skip the one-by-one downloads. Cap Pro imports your entire Loom library in one click — and costs half what Loom charges. Use MIGRATE20 at checkout for an extra 20% off your first year.",
		buttonText: "Migrate to Cap Pro — save 20%",
		buttonHref:
			"/pricing?promo=MIGRATE20&utm_source=loom-downloader&utm_campaign=migrate20",
		secondaryButtonText: "Download Cap free",
		secondaryButtonHref: "/download",
	},
};

const breadcrumbSchema = createBreadcrumbSchema([
	{ name: "Home", url: "https://cap.so" },
	{ name: "Tools", url: "https://cap.so/tools" },
	{
		name: "Loom Video Downloader",
		url: "https://cap.so/tools/loom-downloader",
	},
]);

export default function LoomDownloaderPage() {
	return (
		<>
			<script type="application/ld+json">
				{JSON.stringify(breadcrumbSchema)}
			</script>
			<ToolsPageTemplate
				content={pageContent}
				toolComponent={<LoomDownloader />}
				afterFeatures={
					<section className="px-2 mx-auto mb-12 max-w-[800px] text-center md:mb-20">
						<h2 className="mb-5 text-2xl font-medium text-gray-800 sm:text-3xl">
							Move your Loom videos to Cap
						</h2>
						<p className="mb-5 text-base leading-relaxed text-gray-600 sm:text-lg">
							With Cap Pro, you can import a Loom video into Cap by pasting its
							share link. Organization admins and owners can bulk import Loom
							videos for their members from a CSV file. Team workspaces come
							with every Cap plan, including Free, and{" "}
							<Link
								href="/pricing#pro"
								className="font-semibold text-blue-500 transition-colors hover:text-blue-600"
							>
								Cap Pro
							</Link>{" "}
							is priced per user.
						</p>
						<Link
							href="/migrate-from-loom"
							className="text-base font-semibold text-blue-500 transition-colors sm:text-lg hover:text-blue-600"
						>
							Read the guide to importing Loom videos into Cap
						</Link>
					</section>
				}
			/>
		</>
	);
}
