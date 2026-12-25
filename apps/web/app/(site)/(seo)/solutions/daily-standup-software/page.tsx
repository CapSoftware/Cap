import type { Metadata } from "next";
import { DailyStandupSoftwarePage } from "@/components/pages/seo/DailyStandupSoftwarePage";
import { ogImageUrl } from "@/lib/og/url";
import { createBreadcrumbSchema } from "@/utils/web-schema";

const ogImage = ogImageUrl({
	title: "Async daily standups with video",
	tag: "Solutions",
});

export const metadata: Metadata = {
	title: "Daily Standup Software: Streamline Your Agile Meetings with Cap",
	description:
		"Looking for daily standup software? Discover how Cap helps remote or hybrid teams run async standups efficiently—no more timezone conflicts!",
	openGraph: {
		title: "Daily Standup Software: Streamline Your Agile Meetings with Cap",
		description:
			"Looking for daily standup software? Discover how Cap helps remote or hybrid teams run async standups efficiently—no more timezone conflicts!",
		url: "https://cap.so/solutions/daily-standup-software",
		siteName: "Cap",
		images: [
			{
				url: ogImage,
				width: 1200,
				height: 630,
				alt: "Cap: Daily Standup Software",
			},
		],
		locale: "en_US",
		type: "website",
	},
	twitter: {
		card: "summary_large_image",
		title: "Daily Standup Software: Streamline Your Agile Meetings with Cap",
		description:
			"Looking for daily standup software? Discover how Cap helps remote or hybrid teams run async standups efficiently—no more timezone conflicts!",
		images: [ogImage],
	},
	alternates: {
		canonical: "https://cap.so/solutions/daily-standup-software",
	},
};

const pageUrl = "https://cap.so/solutions/daily-standup-software";

const dailyStandupSoftwareSchema = [
	{
		"@context": "https://schema.org",
		"@type": "WebPage",
		"@id": `${pageUrl}#webpage`,
		url: pageUrl,
		name: "Daily standup software",
		description:
			"How teams use Cap to record async daily standups and share them with a link.",
		isPartOf: { "@id": "https://cap.so/#website" },
		about: { "@id": "https://cap.so/#software" },
		inLanguage: "en",
	},
	createBreadcrumbSchema([
		{ name: "Home", url: "https://cap.so" },
		{ name: "Daily standup software", url: pageUrl },
	]),
	{
		"@context": "https://schema.org",
		"@type": "SoftwareApplication",
		"@id": "https://cap.so/#software",
		name: "Cap",
		url: "https://cap.so",
		description:
			"Cap is an open source screen recorder with instant share links.",
		applicationCategory: "MultimediaApplication",
		downloadUrl: "https://cap.so/download",
		publisher: { "@id": "https://cap.so/#organization" },
	},
];

export default function Page() {
	return (
		<>
			<script type="application/ld+json">
				{JSON.stringify(dailyStandupSoftwareSchema).replace(/</g, "\\u003c")}
			</script>
			<DailyStandupSoftwarePage />
		</>
	);
}
