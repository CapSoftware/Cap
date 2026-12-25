import type { Metadata } from "next";
import { MediaFormatConverter } from "@/components/tools/MediaFormatConverter";
import { ToolsPageTemplate } from "@/components/tools/ToolsPageTemplate";
import type { ToolPageContent } from "@/components/tools/types";
import { ogImageUrl } from "@/lib/og/url";
import { createBreadcrumbSchema } from "@/utils/web-schema";

const ogImage = ogImageUrl({
	title: "Convert AVI to MP4 - free, in your browser",
	tag: "Tools",
});

export const metadata: Metadata = {
	title: "AVI to MP4 Converter - Free Online Video Converter | Cap",
	description:
		"Convert AVI videos to MP4 directly in your browser. Free online converter with no upload needed. Accepts files up to 500 MB and outputs H.264 MP4.",
	keywords: [
		"avi to mp4 converter",
		"convert avi to mp4 online",
		"free avi to mp4",
		"avi to mp4 no upload",
		"browser avi converter",
		"avi to mp4 free online",
		"convert avi video online",
	],
	openGraph: {
		title: "AVI to MP4 Converter - Free Online Video Converter | Cap",
		description:
			"Convert AVI videos to MP4 directly in your browser. Free online converter with no upload needed. Accepts files up to 500 MB and outputs H.264 MP4.",
		url: "https://cap.so/tools/convert/avi-to-mp4",
		siteName: "Cap",
		images: [
			{
				url: ogImage,
				width: 1200,
				height: 630,
				alt: "Convert AVI to MP4 - free, in your browser",
			},
		],
		locale: "en_US",
		type: "website",
	},
	twitter: {
		card: "summary_large_image",
		title: "AVI to MP4 Converter - Free Online Video Converter | Cap",
		description:
			"Convert AVI videos to MP4 directly in your browser. Free online converter with no upload needed. Accepts files up to 500 MB and outputs H.264 MP4.",
		images: [ogImage],
	},
	alternates: {
		canonical: "https://cap.so/tools/convert/avi-to-mp4",
	},
};

const faqs = [
	{
		question: "How do I convert AVI to MP4 online?",
		answer:
			"Open Cap's AVI to MP4 converter and drop in your AVI file, or click to choose it. Click Convert to MP4, preview the result on the page, then click Download MP4 to save the file. The conversion runs in your browser, and the file is not uploaded to a server.",
	},
	{
		question: "Is the AVI to MP4 converter free?",
		answer: "Yes. Cap's AVI to MP4 converter is free to use.",
	},
	{
		question: "Why convert AVI to MP4?",
		answer:
			"AVI is an older video format from Microsoft, and many phones, tablets, smart TVs and web browsers cannot play it. MP4 with H.264 video plays on almost every device and browser, and video sites such as YouTube, Vimeo and Google Drive accept it. Converting an AVI file to MP4 makes it easier to watch, share by email or chat, and upload.",
	},
	{
		question: "What video format does the MP4 file use?",
		answer:
			"MP4 files made by Cap's converter use H.264 video. The video is re-encoded during the conversion.",
	},
	{
		question: "Is there a file size limit?",
		answer: "The converter accepts AVI files up to 500 MB.",
	},
	{
		question: "Which browsers does the converter work in?",
		answer:
			"The converter uses your browser's WebCodecs support. If your browser does not support WebCodecs, the converter asks you to use Chrome or Edge.",
	},
	{
		question: "Do I need to install any software?",
		answer:
			"No. The converter runs in your web browser, so there is nothing to install.",
	},
];

const howToSteps = [
	{
		name: "Choose your AVI file",
		text: "Open Cap's AVI to MP4 converter and drop your AVI file into the converter, or click to choose it.",
	},
	{
		name: "Convert to MP4",
		text: "Click Convert to MP4. The converter turns the AVI file into an MP4 with H.264 video.",
	},
	{
		name: "Download your MP4",
		text: "Preview the result on the page, then click Download MP4 to save it.",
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
	name: "How to convert AVI to MP4 online",
	description:
		"Convert an AVI file to MP4 for free with Cap's converter, which runs in your web browser.",
	step: howToSteps.map((step, index) => ({
		"@type": "HowToStep",
		position: index + 1,
		name: step.name,
		text: step.text,
	})),
	tool: {
		"@type": "HowToTool",
		name: "A web browser with WebCodecs support, such as Chrome or Edge",
	},
};

const breadcrumbSchema = createBreadcrumbSchema([
	{ name: "Home", url: "https://cap.so" },
	{ name: "Tools", url: "https://cap.so/tools" },
	{ name: "Convert", url: "https://cap.so/tools/convert" },
	{
		name: "AVI to MP4 converter",
		url: "https://cap.so/tools/convert/avi-to-mp4",
	},
]);

export default function AVIToMP4Page() {
	const pageContent: ToolPageContent = {
		title: "AVI to MP4 converter",
		description:
			"Convert an AVI file to MP4 for free in your browser. Drop in an AVI file up to 500 MB, click Convert to MP4, then download the MP4. The file is converted on your device and is not uploaded to a server.",
		featuresTitle: "Beyond AVI to MP4",
		featuresDescription:
			"Cap has free converters for other formats, and a screen recorder that exports MP4 or shares a link.",
		features: [
			{
				title: "More free converters",
				description:
					'Cap also converts <a href="/tools/convert/webm-to-mp4">WebM to MP4</a>, <a href="/tools/convert/mov-to-mp4">MOV to MP4</a> and <a href="/tools/convert/mkv-to-mp4">MKV to MP4</a>, and turns MP4 into <a href="/tools/convert/mp4-to-webm">WebM</a> or <a href="/tools/convert/mp4-to-gif">GIF</a>.',
			},
			{
				title: "Export MP4 from Cap",
				description:
					"Record your screen with Cap and export MP4 video at up to 4K and 60 fps from the editor.",
			},
			{
				title: "Share a link instead of a file",
				description:
					"Instant Mode in Cap uploads while you record, so the share link is ready the moment you stop.",
			},
		],
		faqs,
		cta: {
			title: "Cap is the open source Loom alternative",
			description:
				"Cap is an open source screen recorder with instant share links. Download Cap for macOS, Windows or Linux.",
			buttonText: "Download Cap Free",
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
					<MediaFormatConverter initialConversionPath="avi-to-mp4" />
				}
			/>
		</>
	);
}
