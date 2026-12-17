import { Clapperboard, Zap } from "lucide-react";
import { SeoPageTemplate } from "../../seo/SeoPageTemplate";
import type { SeoPageContent } from "../../seo/types";

export const recordScreenContent: SeoPageContent = {
	title: "Record Screen — Capture Your Screen Instantly and Share with a Link",
	description:
		"Cap makes it easy to record your screen on Mac or Windows. Capture in HD with audio and webcam, then share with a link in seconds. Free, open-source, no watermarks.",

	featuresTitle: "Everything You Need to Record Your Screen Professionally",
	featuresDescription:
		"Cap gives you a complete screen recording workflow — from one-click capture to instant sharing — without the complexity",

	features: [
		{
			title: "One-Click Screen Recording",
			description:
				"Record your screen in seconds. Launch Cap, select your recording region, and hit record — no complicated setup, no configuration. Stop recording and your shareable link is ready immediately.",
		},
		{
			title: "HD Recording Up to 4K at 60fps",
			description:
				"Capture your screen in crystal-clear HD at up to 4K resolution and 60fps. Every detail, every animation, and every click is reproduced with perfect clarity for tutorials, demos, and reports.",
		},
		{
			title: "Record Screen and Webcam Together",
			description:
				"Add your face to your screen recording with a picture-in-picture webcam overlay. Perfect for product walkthroughs, course lessons, and video messages where personal presence matters.",
		},
		{
			title: "Capture System Audio and Microphone",
			description:
				"Record both system audio and your microphone simultaneously. Narrate as you go or capture existing audio from apps and browsers — Cap handles both audio tracks cleanly and in sync.",
		},
		{
			title: "Instant Shareable Link",
			description:
				"The moment you stop recording, Cap generates a shareable link. No uploading, no waiting — paste the link anywhere and viewers get instant access to your screen recording.",
		},
		{
			title: "Free with Zero Watermarks",
			description:
				"Cap's Studio Mode lets you record your screen for free with no watermarks, no time limits, and no hidden fees. <a href='/free-screen-recorder'>Download Cap's free screen recorder</a> and start recording today.",
		},
		{
			title: "AI-Powered Captions",
			description:
				"Automatically generate accurate captions from your screen recording. Make recordings accessible, searchable, and easier to follow — no manual transcription needed.",
		},
		{
			title: "Thread Comments on Recordings",
			description:
				"Viewers can leave timestamped comments directly on your screen recording. Collect precise, structured feedback without back-and-forth email threads or follow-up calls.",
		},
	],

	recordingModes: {
		title: "Two Ways to Record Your Screen with Cap",
		description:
			"Whether you need a quick share or a polished production, Cap has a recording mode for you",
		modes: [
			{
				icon: <Zap fill="yellow" className="mb-4 size-8" strokeWidth={1.5} />,
				title: "Instant Mode",
				description:
					"Record your screen and share instantly with a link. The fastest way to capture async updates, bug reports, and quick demos. Free plan includes recordings up to 5 minutes with built-in thread commenting.",
			},
			{
				icon: (
					<Clapperboard
						fill="var(--blue-9)"
						className="mb-4 size-8"
						strokeWidth={1.5}
					/>
				),
				title: "Studio Mode",
				description:
					"Record your screen at full quality up to 4K, completely free for personal use with no time limits. Saves separate screen and webcam tracks for full post-production editing control.",
			},
		],
	},

	comparisonTitle: "How Cap Compares for Recording Your Screen",
	comparisonDescription:
		"Cap is built for the full screen recording workflow — from capture to sharing — without setup overhead",

	comparison: [
		{
			title: "Cap vs Loom on the free plan",
			description:
				"Cap's free plan includes Studio Mode with the full editor and 4K export at 60 fps. Loom's free Starter plan records at up to 720p. <a href='/loom-alternative'>See the full Cap vs Loom comparison</a>.",
		},
		{
			title: "Cap vs Loom on desktop",
			description:
				"Cap Desktop is a native app for macOS, Windows and Linux. Loom's desktop app is available for Windows and Mac only.",
		},
	],

	useCasesTitle: "Why People Use Cap to Record Their Screen",
	useCasesDescription:
		"From quick async updates to polished tutorials — Cap fits every screen recording workflow",

	useCases: [
		{
			title: "Async Team Updates",
			description:
				"Skip recurring status meetings by recording your screen and sharing a link in Slack or email. Your team watches on their own schedule, and timestamped comments keep the feedback structured.",
		},
		{
			title: "Software Tutorials and Documentation",
			description:
				"Create step-by-step screen recordings that walk users through your product or workflow. HD quality and instant links make documentation fast to produce and easy to share.",
		},
		{
			title: "Bug Reports and QA",
			description:
				"Record your screen to capture exactly what went wrong and send the link to your engineering team. A screen recording communicates a bug faster and more clearly than any written description.",
		},
		{
			title: "Client Demos and Presentations",
			description:
				"Record polished product walkthroughs for clients without scheduling a live call. Share instantly and collect feedback through Cap's built-in thread commenting.",
		},
		{
			title: "Employee Training and Onboarding",
			description:
				"Build a searchable library of screen recording training videos that new hires can watch at their own pace. AI-powered captions make every recording accessible and easy to find.",
		},
		{
			title: "Educational Content and Lectures",
			description:
				"Educators use Cap to record their screen for lecture walkthroughs, coding tutorials, and course content. <a href='/solutions/online-classroom-tools'>Learn how Cap supports online teaching</a>.",
		},
	],

	faqsTitle: "Frequently Asked Questions About Recording Your Screen",
	faqs: [
		{
			question: "How do I record my screen?",
			answer:
				"With Cap, recording your screen takes under a minute. Download Cap for Mac or Windows, launch the app, select your recording region (full screen, a specific window, or a custom area), and click Record. When you stop, Cap instantly generates a shareable link. No uploading, no waiting — your screen recording is live and ready to share.",
		},
		{
			question: "Is it free to record your screen with Cap?",
			answer:
				"Yes. Cap's Studio Mode is completely free for personal use with unlimited recording time, no watermarks, and no time limits. Instant Mode on the free plan supports recordings up to 5 minutes with instant shareable links and thread commenting. <a href='/free-screen-recorder'>Download Cap's free screen recorder</a> to get started.",
		},
		{
			question: "Can I record my screen and webcam at the same time?",
			answer:
				"Yes. Cap records your screen and webcam simultaneously with a picture-in-picture overlay. In Studio Mode, the screen and webcam are saved as separate video tracks, giving you full editing flexibility in post-production.",
		},
		{
			question: "Does recording your screen capture audio?",
			answer:
				"Cap captures both system audio and microphone input simultaneously when you record your screen. You can narrate as you go while system sounds play through, or record microphone-only for clean voiceovers. Both audio tracks are synced automatically.",
		},
		{
			question: "How do I record my screen on Mac?",
			answer:
				"Download Cap for macOS and click the Cap icon in your menu bar to start recording your screen. Choose your region and hit Record. <a href='/screen-recorder-mac'>Learn more about screen recording on Mac</a>.",
		},
		{
			question: "How do I record my screen on Windows?",
			answer:
				"Download Cap for Windows and launch it from the system tray. Select your recording region and click Record. <a href='/screen-recorder-windows'>Learn more about screen recording on Windows</a>.",
		},
		{
			question: "Is there a time limit when recording your screen with Cap?",
			answer:
				"Studio Mode in Cap has no time limit on screen recordings — record as long as you need completely free. Instant Mode on the free plan supports recordings up to 5 minutes. Upgrading to Cap Pro removes this limit for Instant Mode as well.",
		},
		{
			question: "How do I share a screen recording?",
			answer:
				"Cap automatically generates a shareable link the moment you stop recording. Copy the link and paste it anywhere — Slack, email, Notion, Jira, or any chat tool. Viewers get instant access to your screen recording without downloading any software.",
		},
	],

	video: {},

	cta: {
		title: "Record Your Screen for Free with Cap",
		buttonText: "Download Cap Free",
		secondaryButtonText: "Try Instant Mode in Browser",
		secondaryButtonHref: "/signup?next=/dashboard/caps/record",
	},
};

export const RecordScreenPage = () => {
	return <SeoPageTemplate content={recordScreenContent} />;
};
