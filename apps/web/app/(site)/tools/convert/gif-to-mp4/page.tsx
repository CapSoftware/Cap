import type { Metadata } from "next";
import { MediaFormatConverter } from "@/components/tools/MediaFormatConverter";
import { ToolsPageTemplate } from "@/components/tools/ToolsPageTemplate";
import type { ToolPageContent } from "@/components/tools/types";
import { ogImageUrl } from "@/lib/og/url";
import { createBreadcrumbSchema } from "@/utils/web-schema";

const ogImage = ogImageUrl({
	title: "GIF to MP4 converter",
	tag: "Tools",
});

const pageDescription =
	"Convert animated GIFs to MP4 videos in your browser. Free, no sign-up, and your files never leave your device.";

export const metadata: Metadata = {
	title: "GIF to MP4 Converter - Free Online, No Upload | Cap",
	description: pageDescription,
	keywords: [
		"gif to mp4",
		"convert gif to mp4",
		"gif to mp4 converter",
		"gif to video",
		"animated gif to mp4",
		"gif to mp4 online",
	],
	openGraph: {
		title: "GIF to MP4 Converter - Free Online, No Upload | Cap",
		description: pageDescription,
		url: "https://cap.so/tools/convert/gif-to-mp4",
		siteName: "Cap",
		images: [
			{
				url: ogImage,
				width: 1200,
				height: 630,
				alt: "GIF to MP4 converter",
			},
		],
		locale: "en_US",
		type: "website",
	},
	twitter: {
		card: "summary_large_image",
		title: "GIF to MP4 Converter - Free Online, No Upload | Cap",
		description: pageDescription,
		images: [ogImage],
	},
	alternates: {
		canonical: "https://cap.so/tools/convert/gif-to-mp4",
	},
};

const faqs = [
	{
		question: "How do I convert a GIF to MP4?",
		answer:
			"Drop your GIF into the converter above, or click to choose a file, then click Convert to MP4. When it finishes, click Download MP4 to save the video.",
	},
	{
		question: "Is my GIF uploaded anywhere?",
		answer:
			"No. The conversion runs in your browser on your own device. Your GIF is never sent to Cap or to any other server.",
	},
	{
		question: "Why convert a GIF to MP4?",
		answer:
			"MP4 uses modern video compression, so the same animation is usually much smaller as an MP4 than as a GIF. Smaller files load faster on websites and are easier to share in chat apps and email.",
	},
	{
		question: "Will the MP4 look the same as my GIF?",
		answer:
			"Every frame keeps its original timing, so the video plays at the same speed as the GIF. The video is encoded as H.264, which is lossy, so fine detail can change slightly. MP4 has no transparency, so transparent areas become white. H.264 also needs an even width and height, so a GIF with an odd size is reduced by one pixel.",
	},
	{
		question: "Is there a file size limit?",
		answer:
			"You can convert GIFs up to 500 MB. Long or large GIFs take longer, because every frame is decoded and encoded on your device. The MP4 has no sound, since GIFs don't contain audio.",
	},
	{
		question: "Which browsers can convert GIFs to MP4?",
		answer:
			"The converter uses the WebCodecs and ImageDecoder features built into the browser. It works in recent desktop versions of Chrome and Edge. If your browser doesn't support them, the converter shows a message instead.",
	},
];

const howToSteps = [
	{
		name: "Add your GIF",
		text: "Drag and drop your animated GIF into the converter, or click to choose a file up to 500 MB.",
	},
	{
		name: "Convert to MP4",
		text: "Click Convert to MP4. Your browser decodes each frame and encodes an H.264 video on your device. Nothing is uploaded.",
	},
	{
		name: "Download your MP4",
		text: "When the conversion finishes, preview the video and click Download MP4 to save it.",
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
	name: "How to convert a GIF to MP4",
	description:
		"Convert an animated GIF to an MP4 video for free in your browser with Cap. No upload required.",
	step: howToSteps.map((step, index) => ({
		"@type": "HowToStep",
		position: index + 1,
		name: step.name,
		text: step.text,
	})),
	tool: {
		"@type": "HowToTool",
		name: "A desktop browser such as Chrome or Edge",
	},
};

const breadcrumbSchema = createBreadcrumbSchema([
	{ name: "Home", url: "https://cap.so" },
	{ name: "Tools", url: "https://cap.so/tools" },
	{ name: "Convert", url: "https://cap.so/tools/convert" },
	{
		name: "GIF to MP4 converter",
		url: "https://cap.so/tools/convert/gif-to-mp4",
	},
]);

export default function GIFToMP4Page() {
	const pageContent: ToolPageContent = {
		title: "GIF to MP4 converter",
		description:
			"Turn animated GIFs into MP4 videos in your browser. Free, private, and nothing to install.",
		featuresTitle: "Why use this GIF to MP4 converter",
		featuresDescription:
			"A simple way to turn a GIF into a smaller video that plays almost anywhere.",
		features: [
			{
				title: "Runs in your browser",
				description:
					"Your GIF is decoded and encoded on your device. Nothing is uploaded, and there's no queue to wait in.",
			},
			{
				title: "Keeps the timing",
				description:
					"Each frame keeps its original delay, so the video plays at the same speed as the GIF.",
			},
			{
				title: "Smaller files",
				description:
					"Video compression usually makes the MP4 much smaller than the GIF, so it loads faster and is easier to share.",
			},
			{
				title: "Plays almost anywhere",
				description:
					"The output is a standard H.264 MP4 that plays on phones, computers, and most websites and chat apps.",
			},
			{
				title: "Private by design",
				description:
					"Your files stay on your device the whole time. Cap never sees them.",
			},
			{
				title: "Free, no sign-up",
				description:
					"There are no accounts, no watermarks, and no limit on how many GIFs you convert.",
			},
		],
		faqs,
		cta: {
			title: "Record your screen with Cap",
			description:
				"Cap is an open source screen recorder. Record your screen, then share a link or export an MP4 or a GIF.",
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
					<MediaFormatConverter initialConversionPath="gif-to-mp4" />
				}
			/>
		</>
	);
}
