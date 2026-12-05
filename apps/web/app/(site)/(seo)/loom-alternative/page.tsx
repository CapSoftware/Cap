import type { Metadata } from "next";
import { LoomAlternativePage } from "@/components/pages/seo/LoomAlternativePage";
import { ogImageUrl } from "@/lib/og/url";
import { createBreadcrumbSchema } from "@/utils/web-schema";

const ogImage = ogImageUrl({
	title: "The open source Loom alternative",
	tag: "Compare",
});

export const metadata: Metadata = {
	title:
		"The Ultimate Loom Alternative: Why Cap is the Best Open-Source Screen Recorder for Mac & Windows",
	description:
		"Looking for the best Loom alternative? Discover Cap, the open-source, privacy-focused screen recorder for Mac & Windows with a built-in Loom video importer. See why users are switching today!",
	openGraph: {
		title:
			"The Ultimate Loom Alternative: Why Cap is the Best Open-Source Screen Recorder",
		description:
			"Looking for the best Loom alternative? Discover Cap with a built-in Loom video importer. Open-source, privacy-focused screen recorder for Mac & Windows.",
		url: "https://cap.so/loom-alternative",
		siteName: "Cap",
		images: [
			{
				url: ogImage,
				width: 1200,
				height: 630,
				alt: "Cap: The Best Loom Alternative",
			},
		],
		locale: "en_US",
		type: "website",
	},
	twitter: {
		card: "summary_large_image",
		title: "The Ultimate Loom Alternative: Cap Screen Recorder",
		description:
			"Looking for the best Loom alternative? Discover Cap, the open-source, privacy-focused screen recorder for Mac & Windows.",
		images: [ogImage],
	},
	alternates: {
		canonical: "https://cap.so/loom-alternative",
	},
};

const pageUrl = "https://cap.so/loom-alternative";

const breadcrumbSchema = createBreadcrumbSchema([
	{ name: "Home", url: "https://cap.so" },
	{ name: "Loom alternative", url: pageUrl },
]);

const pageSchema = {
	"@context": "https://schema.org",
	"@graph": [
		{
			"@type": "WebPage",
			"@id": `${pageUrl}#webpage`,
			url: pageUrl,
			name: "The open source Loom alternative",
			isPartOf: { "@id": "https://cap.so/#website" },
			about: { "@id": "https://cap.so/#software" },
			inLanguage: "en",
		},
		{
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
	],
};

export default function Page() {
	return (
		<>
			<script type="application/ld+json">
				{JSON.stringify(breadcrumbSchema).replace(/</g, "\\u003c")}
			</script>
			<script type="application/ld+json">
				{JSON.stringify(pageSchema).replace(/</g, "\\u003c")}
			</script>
			<LoomAlternativePage />
		</>
	);
}
