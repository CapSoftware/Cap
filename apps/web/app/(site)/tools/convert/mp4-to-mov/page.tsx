import type { Metadata } from "next";
import { MediaFormatConverter } from "@/components/tools/MediaFormatConverter";
import { ToolsPageTemplate } from "@/components/tools/ToolsPageTemplate";
import type { ToolPageContent } from "@/components/tools/types";
import { ogImageUrl } from "@/lib/og/url";
import { createBreadcrumbSchema } from "@/utils/web-schema";

const ogImage = ogImageUrl({
	title: "MP4 to MOV converter",
	tag: "Tools",
});

const pageDescription =
	"Convert MP4 videos to QuickTime MOV in your browser. The video and audio are copied as they are, and your files never leave your device.";

export const metadata: Metadata = {
	title: "MP4 to MOV Converter - Free Online, Same Quality | Cap",
	description: pageDescription,
	keywords: [
		"mp4 to mov",
		"convert mp4 to mov",
		"mp4 to mov converter",
		"mp4 to quicktime",
		"mp4 to mov online",
	],
	openGraph: {
		title: "MP4 to MOV Converter - Free Online, Same Quality | Cap",
		description: pageDescription,
		url: "https://cap.so/tools/convert/mp4-to-mov",
		siteName: "Cap",
		images: [
			{
				url: ogImage,
				width: 1200,
				height: 630,
				alt: "MP4 to MOV converter",
			},
		],
		locale: "en_US",
		type: "website",
	},
	twitter: {
		card: "summary_large_image",
		title: "MP4 to MOV Converter - Free Online, Same Quality | Cap",
		description: pageDescription,
		images: [ogImage],
	},
	alternates: {
		canonical: "https://cap.so/tools/convert/mp4-to-mov",
	},
};

const faqs = [
	{
		question: "How do I convert MP4 to MOV?",
		answer:
			"Drop your MP4 into the converter above, or click to choose a file, then click Convert to MOV. When it finishes, click Download MOV to save the file.",
	},
	{
		question: "Is my video uploaded anywhere?",
		answer:
			"No. The conversion runs in your browser on your own device. Your video is never sent to Cap or to any other server.",
	},
	{
		question: "Does converting MP4 to MOV change the quality?",
		answer:
			"No. The converter copies the video and audio streams into a QuickTime MOV file without re-encoding them, so the picture and sound are exactly the same as in your MP4.",
	},
	{
		question: "Why convert MP4 to MOV?",
		answer:
			"Some editing apps, devices, and workflows only accept QuickTime MOV files. Converting gives you a MOV with the same video and audio, ready to import.",
	},
	{
		question: "Is there a file size limit?",
		answer:
			"You can convert MP4 files up to 500 MB. Because nothing is re-encoded, conversion is usually quick, even for long videos.",
	},
	{
		question: "Do I need to install anything?",
		answer:
			"No. The converter runs in your browser, with no app, plugin, or account needed.",
	},
];

const howToSteps = [
	{
		name: "Add your MP4",
		text: "Drag and drop your MP4 into the converter, or click to choose a file up to 500 MB.",
	},
	{
		name: "Convert to MOV",
		text: "Click Convert to MOV. Your browser copies the video and audio into a QuickTime MOV file on your device. Nothing is uploaded.",
	},
	{
		name: "Download your MOV",
		text: "When the conversion finishes, click Download MOV to save the file.",
	},
];

const faqStructuredData = {
	"@context": "https://schema.org",
	"@type": "FAQPage",
	mainEntity: faqs.map((faq) => ({
		"@type": "Question",
		name: faq.question,
		acceptedAnswer: {
			"@type": "Answer",
			text: faq.answer,
		},
	})),
};

const howToStructuredData = {
	"@context": "https://schema.org",
	"@type": "HowTo",
	name: "How to convert MP4 to MOV",
	description:
		"Convert an MP4 video to a QuickTime MOV file for free in your browser with Cap. No upload required.",
	step: howToSteps.map((step, index) => ({
		"@type": "HowToStep",
		position: index + 1,
		name: step.name,
		text: step.text,
	})),
	tool: {
		"@type": "HowToTool",
		name: "A modern web browser",
	},
};

const breadcrumbSchema = createBreadcrumbSchema([
	{ name: "Home", url: "https://cap.so" },
	{ name: "Tools", url: "https://cap.so/tools" },
	{ name: "Convert", url: "https://cap.so/tools/convert" },
	{
		name: "MP4 to MOV converter",
		url: "https://cap.so/tools/convert/mp4-to-mov",
	},
]);

export default function MP4ToMOVPage() {
	const pageContent: ToolPageContent = {
		title: "MP4 to MOV converter",
		description:
			"Convert an MP4 file to MOV for free in your browser. Drop in an .mp4 file up to 500 MB, click Convert to MOV, then download the MOV. The file is converted on your device and is not uploaded to a server.",
		featuresTitle: "Why use this MP4 to MOV converter",
		featuresDescription:
			"A quick way to get a MOV file from an MP4 without changing the video or audio.",
		features: [
			{
				title: "Same quality",
				description:
					"The video and audio are copied into the MOV file as they are. Nothing is re-encoded.",
			},
			{
				title: "Fast",
				description:
					"Copying streams is much quicker than re-encoding, so even long videos convert quickly.",
			},
			{
				title: "Runs in your browser",
				description:
					"The conversion happens on your device. Nothing is uploaded, and there's no queue to wait in.",
			},
			{
				title: "Ready for Mac apps",
				description:
					"The output is a standard QuickTime MOV that opens in QuickTime Player and other apps that read MOV files.",
			},
			{
				title: "Private by design",
				description:
					"Your files stay on your device the whole time. Cap never sees them.",
			},
			{
				title: "Free, no sign-up",
				description:
					"There are no accounts, no watermarks, and no limit on how many videos you convert.",
			},
		],
		faqs,
		cta: {
			title: "Record your screen with Cap",
			description:
				"Cap is an open source screen recorder. Record your screen, then share a link or export an MP4 in a few clicks.",
			buttonText: "Download Cap",
		},
	};

	return (
		<>
			<script
				type="application/ld+json"
				dangerouslySetInnerHTML={{
					__html: JSON.stringify(breadcrumbSchema),
				}}
			/>
			<script
				type="application/ld+json"
				dangerouslySetInnerHTML={{
					__html: JSON.stringify(faqStructuredData),
				}}
			/>
			<script
				type="application/ld+json"
				dangerouslySetInnerHTML={{
					__html: JSON.stringify(howToStructuredData),
				}}
			/>
			<ToolsPageTemplate
				content={pageContent}
				toolComponent={
					<MediaFormatConverter initialConversionPath="mp4-to-mov" />
				}
			/>
		</>
	);
}
