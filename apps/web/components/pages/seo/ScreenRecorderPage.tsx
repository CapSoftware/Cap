import { SeoPageTemplate } from "../../seo/SeoPageTemplate";
import type { SeoPageContent } from "../../seo/types";

export const screenRecorderContent: SeoPageContent = {
	title: "Screen Recorder: High-Quality, User-Friendly, and 100% Free Locally",
	description:
		"Cap is a powerful, user-friendly screen recorder and is 100% free locally with no usage limits. Perfect for team collaboration, creating tutorials, or recording professional presentations with ease and precision.",

	featuresTitle: "Key Features",
	featuresDescription:
		"Create stunning screen recordings with powerful collaboration features.",

	features: [
		{
			title: "Easy to Use",
			description:
				"Start recording with just a few clicks. No complex setup needed. Check out our <a href='/how-to-screen-record'>how to screen record guide</a> to get started in minutes.",
		},
		{
			title: "High-Quality Recording",
			description:
				"Capture crystal-clear footage with smooth frame rates and synchronized audio.",
		},
		{
			title: "Cross-Platform Support",
			description:
				"Whether you need to <a href='/screen-recorder-mac'>screen record on Mac</a> or use a <a href='/screen-recorder-windows'>Windows screen recorder</a>, Cap works perfectly on both platforms.",
		},
		{
			title: "Completely Free",
			description:
				"Enjoy professional-grade screen recording without any cost or subscription fees. Try our <a href='/free-screen-recorder'>free screen recorder</a> today.",
		},
		{
			title: "Unlimited Cloud Storage",
			description:
				"Store and share your recordings effortlessly with unlimited cloud storage.",
		},
		{
			title: "Advanced Team Collaboration",
			description:
				"Boost team productivity with features designed for efficient collaboration and easy sharing.",
		},
		{
			title: "Professional Software",
			description:
				"Cap is professional-grade <a href='/screen-recording-software'>screen recording software</a> that's both powerful and easy to use.",
		},
	],

	useCasesTitle: "Popular Uses",
	useCasesDescription:
		"Explore how Cap can support your team's productivity and streamline your workflow",

	useCases: [
		{
			title: "Team Collaboration",
			description:
				"Enhance teamwork with easy screen sharing for feedback and collaboration.",
		},
		{
			title: "Tutorial Creation",
			description:
				"Quickly create engaging tutorials and instructional videos.",
		},
		{
			title: "Professional Presentations",
			description:
				"Record polished presentations and demos for clients or internal team use.",
		},
		{
			title: "Educational Content",
			description:
				"Develop high-quality educational videos or training materials with ease.",
		},
	],

	guideSection: {
		title: "How to capture your screen with Cap",
		paragraphs: [
			"Screen capture covers two things: a still screenshot and a video recording of your screen. Cap does both in one app on macOS, Windows and Linux, and captures a whole display, a single window or an area you select.",
			"For a quick still, the shortcuts built into your computer work too. On a Mac, press Shift-Command-5 to open Screenshot. On Windows 11, press Windows logo key + Shift + S to capture an image snip with Snipping Tool. To annotate a capture, record video with your camera and microphone, or share it as a link, use Cap:",
		],
		steps: [
			"<a href='/download'>Download Cap</a>, open it and choose Instant, Studio or Screenshot mode in the main window.",
			"Under Choose a capture source, click Display, Window or Area. For Area, click and drag to select the part of the screen you want.",
			"In Instant or Studio mode, pick a camera and microphone, or leave them set to No camera and No microphone.",
			"Click Start recording. In Screenshot mode, the button reads Take screenshot.",
			"In Instant or Studio mode, click Stop recording when you are done. Instant mode has your share link ready the moment you stop, and Studio mode opens the editor.",
		],
	},

	comparisonTable: {
		title: "Three ways to capture your screen in Cap",
		headers: ["Mode", "What it captures", "What you get"],
		rows: [
			[
				"Instant",
				"Video of a display, window or area, with your camera and microphone if you want them",
				"The recording uploads while you record, so the share link is ready the moment you stop",
			],
			[
				"Studio",
				"Video of a display, window or area, recorded to your computer",
				"The editor opens when you stop. Export an MP4 at up to 4K and 60 fps, a GIF, or a shareable link",
			],
			[
				"Screenshot",
				"Stills of a display, window or area",
				"Annotate with arrows, shapes, text, drawing and blur or pixelate masks, then copy, save or share",
			],
		],
	},

	faqsTitle: "Frequently Asked Questions",
	faqs: [
		{
			question: "Is Cap a free screen recorder?",
			answer:
				"Yes, Cap offers a powerful free version, making it one of the best free screen recorders available. The local version is 100% free with no usage limits, but Cap Pro is available for users who need additional features.",
		},
		{
			question: "Can I download Cap on multiple devices?",
			answer:
				"Yes, Cap is cross-platform and can be downloaded on macOS and Windows, allowing you to use it across multiple devices.",
		},
		{
			question: "What platforms does Cap support?",
			answer:
				"Cap is compatible with <a href='/screen-recorder-mac'>macOS</a> and <a href='/screen-recorder-windows'>Windows</a>, making it versatile for any user or team. Our <a href='/free-screen-recorder'>free screen recorder</a> works great on both platforms.",
		},
		{
			question: "How does Cap improve team productivity?",
			answer:
				"Cap’s advanced collaboration features make it easy to share, review, and provide feedback on screen recordings, helping teams work more effectively together.",
		},
	],

	video: {},

	cta: {
		title:
			"Get Started with Cap – The Easy, High-Quality, and Free Screen Recorder",
		buttonText: "Download Cap Free",
	},
};

export const ScreenRecorderPage = () => {
	return <SeoPageTemplate content={screenRecorderContent} />;
};
