import type { Metadata } from "next";
import { ToolsPageTemplate } from "@/components/tools/ToolsPageTemplate";
import type { ToolPageContent } from "@/components/tools/types";
import { VideoCompressor } from "@/components/tools/VideoCompressor";
import { buildMarketingMetadata } from "@/lib/og/url";
import {
	createBreadcrumbSchema,
	createFAQSchema,
	createHowToSchema,
} from "@/utils/web-schema";

export const metadata: Metadata = {
	...buildMarketingMetadata({
		title: "Free Video Compressor: Reduce Video File Size Online | Cap",
		description:
			"Compress MP4, MOV and WebM videos for free in your browser. Pick a size, optionally lower the resolution, and download a smaller MP4. No upload, no sign-up.",
		path: "/tools/video-compressor",
		ogTitle: "Compress videos free, right in your browser",
		ogTag: "Tools",
	}),
	keywords: [
		"video compressor",
		"compress video",
		"free video compressor",
		"reduce video file size",
		"video size reducer",
		"compress mp4",
		"compress video online",
	],
};

const faqs = [
	{
		question: "How does the video compressor work?",
		answer:
			"Choose a video, pick a size and select Compress video. Your browser decodes the video and encodes it again as H.264 at a lower bitrate, and at a lower resolution if you picked one. The whole process runs on your device.",
	},
	{
		question: "Is my video uploaded anywhere?",
		answer:
			"No. Your file never leaves your device. All the work happens in this browser tab, so nothing is sent to Cap or anyone else.",
	},
	{
		question: "Which video formats can I compress?",
		answer:
			"MP4, MOV and WebM. You always get back an MP4 file with H.264 video and AAC audio, which plays on almost any phone, computer or browser.",
	},
	{
		question: "Is there a file size limit?",
		answer:
			"You can compress files up to 500 MB. Longer and higher resolution videos take longer, because the work happens on your own computer.",
	},
	{
		question: "Will compressing lower the quality?",
		answer:
			"Some detail is lost, because the video is encoded again at a lower bitrate. Higher quality keeps more detail and Smaller file saves more space. Lowering the resolution saves the most.",
	},
	{
		question: "Which size should I pick?",
		answer:
			"Balanced suits most videos. Pick Smaller file when you need to fit an upload or attachment limit, and Higher quality when the video has small text or fine detail.",
	},
	{
		question: "Which browsers are supported?",
		answer:
			"Recent versions of Chrome and Edge on a desktop computer work best. The tool needs the browser's built-in video encoder, and if your browser doesn't have one, the page will tell you.",
	},
	{
		question: "Is the video compressor free?",
		answer:
			"Yes. There is no sign-up, no watermark and no limit on how many videos you compress.",
	},
];

const howToSteps = [
	{
		name: "Choose your video",
		text: "Drag an MP4, MOV or WebM file up to 500 MB onto the page, or click to browse your files.",
	},
	{
		name: "Pick a size",
		text: "Choose Smaller file, Balanced or Higher quality. To save more space, also pick a max resolution such as 1080p or 720p.",
	},
	{
		name: "Compress and download",
		text: "Select Compress video. When it finishes, compare the original and new file sizes, then download the MP4.",
	},
];

const faqSchema = createFAQSchema(faqs);

const howToSchema = createHowToSchema({
	name: "How to compress a video online",
	description:
		"Make a video file smaller for free in your browser, without uploading it.",
	steps: howToSteps,
});

const breadcrumbSchema = createBreadcrumbSchema([
	{ name: "Home", url: "https://cap.so" },
	{ name: "Tools", url: "https://cap.so/tools" },
	{
		name: "Video Compressor",
		url: "https://cap.so/tools/video-compressor",
	},
]);

const pageContent: ToolPageContent = {
	title: "Free video compressor",
	description:
		"Make a video file smaller right in your browser. Your video never leaves your device.",
	featuresTitle: "A simple way to shrink a video",
	featuresDescription:
		"Pick a size, press one button and download a smaller MP4. Everything happens on your own computer.",
	features: [
		{
			title: "Runs in your browser",
			description:
				"Your video is compressed on your device with the browser's built-in video encoder. Nothing is uploaded.",
		},
		{
			title: "Three simple sizes",
			description:
				"Choose Smaller file, Balanced or Higher quality. The bitrate is set from your video's resolution and current size.",
		},
		{
			title: "Optional lower resolution",
			description:
				"Scale down to 1080p, 720p or 480p for an even smaller file. Videos are never scaled up.",
		},
		{
			title: "An MP4 that plays anywhere",
			description:
				"You get an MP4 with H.264 video and AAC audio, which plays on almost any phone, computer or browser.",
		},
		{
			title: "See what you saved",
			description:
				"The original and new file sizes are shown side by side, with a preview, before you download.",
		},
		{
			title: "Free, no sign-up",
			description:
				"No account, no watermark and no limit on how many videos you compress.",
		},
	],
	faqs,
	cta: {
		title: "Share screen recordings without the big file",
		description:
			"Cap is a free, open source screen recorder. It shares a link the moment you stop recording, so there is nothing to compress or attach.",
		buttonText: "Download Cap Free",
	},
};

export default function VideoCompressorPage() {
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
					__html: JSON.stringify(faqSchema),
				}}
			/>
			<script
				type="application/ld+json"
				dangerouslySetInnerHTML={{
					__html: JSON.stringify(howToSchema),
				}}
			/>
			<ToolsPageTemplate
				content={pageContent}
				toolComponent={<VideoCompressor />}
			/>
		</>
	);
}
