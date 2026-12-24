import type { Metadata } from "next";
import { MediaFormatConverter } from "@/components/tools/MediaFormatConverter";
import { ToolsPageTemplate } from "@/components/tools/ToolsPageTemplate";
import type { ToolPageContent } from "@/components/tools/types";
import { ogImageUrl } from "@/lib/og/url";
import { createBreadcrumbSchema } from "@/utils/web-schema";

const ogImage = ogImageUrl({
	title: "Convert MKV to MP4 - free, in your browser",
	tag: "Tools",
});

export const metadata: Metadata = {
	title: "MKV to MP4 Converter | Free Online Video Converter | Cap",
	description:
		"Convert MKV videos to MP4 directly in your browser. Free online converter with no upload needed. Accepts files up to 500 MB and outputs H.264 MP4.",
	openGraph: {
		title: "MKV to MP4 Converter | Free Online Video Converter",
		description:
			"Convert MKV videos to MP4 directly in your browser. Free online converter with no upload needed. Accepts files up to 500 MB and outputs H.264 MP4.",
		images: [
			{
				url: ogImage,
				width: 1200,
				height: 630,
				alt: "Convert MKV to MP4 - free, in your browser",
			},
		],
	},
	twitter: {
		card: "summary_large_image",
		title: "MKV to MP4 Converter | Free Online Video Converter",
		description:
			"Convert MKV videos to MP4 directly in your browser. Free online converter with no upload needed. Accepts files up to 500 MB and outputs H.264 MP4.",
		images: [ogImage],
	},
	alternates: {
		canonical: "https://cap.so/tools/convert/mkv-to-mp4",
	},
};

const faqs = [
	{
		question: "How do I convert MKV to MP4 online?",
		answer:
			"Open Cap's MKV to MP4 converter and drop in your MKV file, or click to choose it. Click Convert to MP4, preview the result on the page, then click Download MP4 to save the file. The conversion runs in your browser, and the file is not uploaded to a server.",
	},
	{
		question: "Is the MKV to MP4 converter free?",
		answer: "Yes. Cap's MKV to MP4 converter is free to use.",
	},
	{
		question: "What video format does the MP4 file use?",
		answer:
			"MP4 files made by Cap's converter use H.264 video. The video is re-encoded during the conversion.",
	},
	{
		question: "Is there a file size limit?",
		answer: "The converter accepts MKV files up to 500 MB.",
	},
	{
		question: "Which browsers does the converter work in?",
		answer:
			"The converter uses your browser's WebCodecs support. If your browser does not support WebCodecs, the converter asks you to use Chrome or Edge.",
	},
];

const breadcrumbSchema = createBreadcrumbSchema([
	{ name: "Home", url: "https://cap.so" },
	{ name: "Tools", url: "https://cap.so/tools" },
	{ name: "Convert", url: "https://cap.so/tools/convert" },
	{
		name: "MKV to MP4 converter",
		url: "https://cap.so/tools/convert/mkv-to-mp4",
	},
]);

export default function MKVToMP4Page() {
	const pageContent: ToolPageContent = {
		title: "MKV to MP4 converter",
		description:
			"Convert an MKV file to MP4 for free in your browser. Drop in an MKV file up to 500 MB, click Convert to MP4, then download the MP4. The file is converted on your device and is not uploaded to a server.",
		featuresTitle: "Beyond MKV to MP4",
		featuresDescription:
			"The converter runs in your web browser. Cap also has free converters for other formats, and a screen recorder that exports MP4.",
		features: [
			{
				title: "No installation required",
				description:
					"No need to download or install any software. Just open the page and start converting.",
			},
			{
				title: "More free converters",
				description:
					'Cap also converts <a href="/tools/convert/webm-to-mp4">WebM to MP4</a>, <a href="/tools/convert/mov-to-mp4">MOV to MP4</a> and <a href="/tools/convert/avi-to-mp4">AVI to MP4</a>, and turns MP4 into <a href="/tools/convert/mp4-to-webm">WebM</a> or <a href="/tools/convert/mp4-to-gif">GIF</a>.',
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
			<ToolsPageTemplate
				content={pageContent}
				toolComponent={
					<MediaFormatConverter initialConversionPath="mkv-to-mp4" />
				}
			/>
		</>
	);
}
