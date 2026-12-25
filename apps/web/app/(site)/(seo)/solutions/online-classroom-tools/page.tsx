import type { Metadata } from "next";
import { OnlineClassroomToolsPage } from "@/components/pages/seo/OnlineClassroomToolsPage";
import { ogImageUrl } from "@/lib/og/url";
import { createBreadcrumbSchema } from "@/utils/web-schema";

const ogImage = ogImageUrl({
	title: "Online classroom tools for educators",
	tag: "Solutions",
});

export const metadata: Metadata = {
	title: "Online Classroom Tools: Empower Remote Teaching with Cap",
	description:
		"Searching for online classroom tools? Learn how Cap's screen recorder helps educators create engaging lessons, manage student feedback, and streamline remote learning.",
	openGraph: {
		title: "Online Classroom Tools: Empower Remote Teaching with Cap",
		description:
			"Learn how Cap's screen recorder helps educators create engaging lessons, manage student feedback, and streamline remote learning.",
		url: "https://cap.so/solutions/online-classroom-tools",
		siteName: "Cap",
		images: [
			{
				url: ogImage,
				width: 1200,
				height: 630,
				alt: "Cap: Online Classroom Tools",
			},
		],
		locale: "en_US",
		type: "website",
	},
	twitter: {
		card: "summary_large_image",
		title: "Online Classroom Tools | Cap Screen Recorder",
		description:
			"Learn how Cap's screen recorder helps educators create engaging lessons, manage student feedback, and streamline remote learning.",
		images: [ogImage],
	},
	alternates: {
		canonical: "https://cap.so/solutions/online-classroom-tools",
	},
};

const pageUrl = "https://cap.so/solutions/online-classroom-tools";

const onlineClassroomToolsSchema = [
	{
		"@context": "https://schema.org",
		"@type": "WebPage",
		"@id": `${pageUrl}#webpage`,
		url: pageUrl,
		name: "Online classroom tools",
		description:
			"How educators use Cap to record lessons and share them with students.",
		isPartOf: { "@id": "https://cap.so/#website" },
		about: { "@id": "https://cap.so/#software" },
		inLanguage: "en",
	},
	createBreadcrumbSchema([
		{ name: "Home", url: "https://cap.so" },
		{ name: "Online classroom tools", url: pageUrl },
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
				{JSON.stringify(onlineClassroomToolsSchema).replace(/</g, "\\u003c")}
			</script>
			<OnlineClassroomToolsPage />
		</>
	);
}
