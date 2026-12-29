import type { ToolPageContent } from "@/components/tools/types";

export const trimVideoContent: ToolPageContent = {
	slug: "trim-video-online",
	title: "Trim Video Online",
	description:
		"Cut unwanted sections from MP4, WebM, MOV and more. Instantly in your browser with zero quality loss.",
	publishedAt: "2023-11-21",
	category: "Tools",
	author: "Cap",
	tags: ["Video Trimming", "Online Tools", "Browser", "Free"],

	cta: {
		title: "The open source Loom alternative",
		description:
			"Cap is lightweight, powerful, and cross-platform. Record and share securely in seconds with custom S3 bucket support..",
		buttonText: "Download Cap Free",
	},

	featuresTitle: "Why Use Cap's Online Video Trimmer?",
	featuresDescription:
		"Our local-first trimmer does one thing stupid-fast: cut video. No sign-ups, no waiting.",
	features: [
		{
			title: "Instant & Private",
			description:
				"All processing happens on-device. Nothing ever touches our servers.",
		},
		{
			title: "Lossless Export",
			description:
				"We snip at keyframes, so quality stays identical to the original.",
		},
		{
			title: "Any Format",
			description:
				"MP4, WebM, MOV, MKV, GIF. If your browser plays it, we can trim it.",
		},
		{
			title: "No Watermarks",
			description: "Free means free. Your clip stays clean.",
		},
		{
			title: "Works Offline",
			description:
				"Once the page loads you can trim even without internet. Perfect on planes.",
		},
	],

	faqs: [
		{
			question: "What's the maximum file size?",
			answer:
				"Browser memory is the only limit. Works fine up to ~500MB in Chrome.",
		},
		{
			question: "Can I trim Zoom or Loom recordings?",
			answer: "Absolutely. Export the MP4/WebM first, then drag it in here.",
		},
		{
			question: "How does the online trimmer work?",
			answer:
				"Our trimmer uses the MediaRecorder API to capture the portion of video you selected, then saves it as a new file. This all happens locally in your browser.",
		},
		{
			question: "Which browsers work best?",
			answer:
				"Chrome, Edge, and Firefox provide the best performance and compatibility. Safari has some limitations with video processing in the browser.",
		},
	],
};
