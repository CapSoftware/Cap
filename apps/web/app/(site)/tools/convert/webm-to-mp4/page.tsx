import type { Metadata } from "next";
import { MediaFormatConverter } from "@/components/tools/MediaFormatConverter";
import { ToolsPageTemplate } from "@/components/tools/ToolsPageTemplate";
import type { ToolPageContent } from "@/components/tools/types";
import { ogImageUrl } from "@/lib/og/url";
import { createBreadcrumbSchema } from "@/utils/web-schema";

const ogImage = ogImageUrl({
	title: "WebM to MP4 converter",
	tag: "Tools",
});

export const metadata: Metadata = {
	title: "Convert WebM to MP4 free online | Cap",
	description:
		"Convert WebM to MP4 for free in your browser. Drop in a .webm file up to 500 MB and download an MP4 with H.264 video. The file is not uploaded to a server.",
	keywords: [
		"webm to mp4 converter",
		"convert webm to mp4 online",
		"free webm to mp4",
		"webm to mp4 no upload",
		"browser webm converter",
		"webm to mp4 free online",
		"convert webm video online",
		"screen recording webm to mp4",
		"webm to mp4",
		"convert webm to mp4",
		".webm to mp4",
		"webm file to mp4",
	],
	openGraph: {
		title: "Convert WebM to MP4 free online | Cap",
		description:
			"Convert WebM to MP4 for free in your browser. Drop in a .webm file up to 500 MB and download an MP4 with H.264 video. The file is not uploaded to a server.",
		url: "https://cap.so/tools/convert/webm-to-mp4",
		siteName: "Cap",
		images: [
			{
				url: ogImage,
				width: 1200,
				height: 630,
				alt: "WebM to MP4 converter",
			},
		],
		locale: "en_US",
		type: "website",
	},
	twitter: {
		card: "summary_large_image",
		title: "Convert WebM to MP4 free online | Cap",
		description:
			"Convert WebM to MP4 for free in your browser. Drop in a .webm file up to 500 MB and download an MP4 with H.264 video. The file is not uploaded to a server.",
		images: [ogImage],
	},
	alternates: {
		canonical: "https://cap.so/tools/convert/webm-to-mp4",
	},
};

const faqs = [
	{
		question: "How do I convert WebM to MP4 online?",
		answer:
			"Open Cap's WebM to MP4 converter and drop in your WebM file, or click to choose it. Click Convert to MP4, preview the result on the page, then click Download MP4 to save the file. The conversion runs in your browser, and the file is not uploaded to a server.",
	},
	{
		question: "Is the WebM to MP4 converter free?",
		answer: "Yes. Cap's WebM to MP4 converter is free to use.",
	},
	{
		question: "What video format does the MP4 file use?",
		answer:
			"MP4 files made by Cap's converter use H.264 video. The video is re-encoded during the conversion.",
	},
	{
		question: "Is there a file size limit?",
		answer: "The converter accepts WebM files up to 500 MB.",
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
		name: "Choose your WebM file",
		text: "Open Cap's WebM to MP4 converter and drop your WebM file into the converter, or click to choose it. The converter accepts files up to 500 MB.",
	},
	{
		name: "Convert to MP4",
		text: "Click Convert to MP4. The file is converted in your browser and is not uploaded to a server.",
	},
	{
		name: "Download your MP4",
		text: "Preview the result on the page, then click Download MP4 to save the MP4 file with H.264 video.",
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
	name: "How to convert WebM to MP4 online",
	description:
		"Convert a WebM file to MP4 for free with Cap's converter, which runs in your web browser.",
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
		name: "WebM to MP4 converter",
		url: "https://cap.so/tools/convert/webm-to-mp4",
	},
]);

export default function WebmToMp4Page() {
	const pageContent: ToolPageContent = {
		title: "WebM to MP4 converter",
		description:
			"Convert a WebM file to MP4 for free in your browser. Drop in a .webm file up to 500 MB, click Convert to MP4, then download the MP4. The file is converted on your device and is not uploaded to a server.",
		featuresTitle: "Convert WebM to MP4 in your browser",
		featuresDescription:
			"Cap's free converter turns a WebM file into an MP4 on your device. Cap also has converters for other formats, and a screen recorder that exports MP4.",
		features: [
			{
				title: "Converted on your device",
				description:
					"The WebM file is converted in your web browser and is not uploaded to a server.",
			},
			{
				title: "MP4 with H.264 video",
				description:
					"MP4 files made by the converter use H.264 video. Preview the result on the page, then click Download MP4.",
			},
			{
				title: "Files up to 500 MB",
				description:
					"Drop in a WebM file up to 500 MB, or click to choose one from your computer.",
			},
			{
				title: "No installation required",
				description:
					"The converter runs in your web browser, so there is nothing to install.",
			},
			{
				title: "More free converters",
				description:
					'Cap also converts <a href="/tools/convert/mov-to-mp4">MOV to MP4</a>, <a href="/tools/convert/avi-to-mp4">AVI to MP4</a> and <a href="/tools/convert/mkv-to-mp4">MKV to MP4</a>, and turns MP4 into <a href="/tools/convert/mp4-to-webm">WebM</a> or <a href="/tools/convert/mp4-to-gif">GIF</a>.',
			},
			{
				title: "Export MP4 from Cap",
				description:
					"Record your screen with Cap and export MP4 video at up to 4K and 60 fps from the editor.",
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
					<MediaFormatConverter initialConversionPath="webm-to-mp4" />
				}
			/>
		</>
	);
}
