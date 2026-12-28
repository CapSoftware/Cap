import Image from "next/image";
import { CAP_CHROME_EXTENSION_URL } from "@/lib/chrome-extension";
import { SeoPageTemplate } from "../../seo/SeoPageTemplate";
import type { SeoPageContent } from "../../seo/types";

export const googleChromeScreenRecorderContent: SeoPageContent = {
	title:
		"Google Chrome screen recorder: record your screen right from the browser",
	description:
		"Cap is a free, open source screen recorder for Google Chrome. Add the extension from the Chrome Web Store and record a tab, a window, the full screen, or your camera.",

	featuresTitle: "A screen recorder for Google Chrome",
	featuresDescription:
		"Cap is an open source screen recorder with instant share links, and its Chrome extension is available on the Chrome Web Store.",

	features: [
		{
			title: "Add Cap to Chrome",
			description:
				"Get the Cap extension from the Chrome Web Store and record your screen in Google Chrome.",
		},
		{
			title: "Instant share links",
			description:
				"Share your recording with a link, or invite specific viewers by email without adding them to your organization.",
		},
		{
			title: "Record a tab, a window or the full screen",
			description:
				"Capture a single Chrome tab, a window, or your full screen, depending on what you want to show.",
		},
		{
			title: "Camera on its own or with your screen",
			description:
				"The Chrome extension can show a webcam overlay on the recorded tab on pages where Chrome allows extension overlays, or record the camera on its own. In Cap Desktop, Studio Mode lets you switch scenes in the editor, including camera only, split screen and hidden camera.",
		},
		{
			title: "Free and open source",
			description:
				"Cap is <a href='/open-source-screen-recorder'>open source</a> and has a free plan for personal use. Teams that need full control can self-host Cap so recordings never leave their own infrastructure.",
		},
	],

	video: {
		title: "See the Cap Chrome Extension in Action",
	},

	comparisonTitle: "Record your screen in Chrome",
	comparisonDescription:
		"Cap's Chrome extension, available on the Chrome Web Store, can record a browser tab, a window, the full screen, or the camera on its own. You can also <a href='/record-screen'>record your screen</a> straight from the browser in the Cap dashboard.",
	comparison: [
		{
			title: "A desktop app when you want one",
			description:
				"Cap Desktop is a native app for macOS, Windows and Linux, with Instant, Studio and Screenshot modes. <a href='/download'>Download Cap</a> to record outside the browser.",
		},
		{
			title: "Own your recordings",
			description:
				"Recordings can live in Cap Cloud, or with Cap Pro, in your own S3-compatible bucket or Google Drive. Studio Mode in Cap Desktop records to your computer.",
		},
	],

	useCasesTitle: "What people record with Cap on Chrome",
	useCasesDescription:
		"Bug reports, updates, support walkthroughs and demos, recorded in the browser and shared with a link.",

	useCases: [
		{
			title: "Bug reports and QA",
			description:
				"Record the bug in a Chrome tab, a window or the full screen, and share the recording with a link.",
		},
		{
			title: "Async standups and updates",
			description:
				"Record an update of your screen in Chrome and share it with your team as a link.",
		},
		{
			title: "Customer support and onboarding",
			description:
				"Walk a customer through a workflow in a recording and send them the link.",
		},
		{
			title: "Tutorials and demos",
			description:
				"Show your product, design, or web app in action. For more polished <a href='/screen-recorder'>screen recordings</a>, Studio Mode in Cap Desktop opens the editor when you stop, with backgrounds, zooms that follow your cursor and captions.",
		},
	],

	faqsTitle: "Frequently asked questions",
	faqs: [
		{
			question: "Is there a screen recorder for Google Chrome?",
			answer:
				"Yes. Cap has a Chrome extension, available on the Chrome Web Store, that can record a browser tab, a window, the full screen, or the camera on its own. Cap is open source and has a free plan for personal use.",
		},
		{
			question: "How do I record my screen on Google Chrome?",
			answer:
				"Add the Cap extension from the Chrome Web Store, then choose what to record: a tab, a window, the full screen, or the camera on its own. You can also record your screen straight from the browser in the Cap dashboard.",
		},
		{
			question: "Is the Cap Chrome extension free?",
			answer:
				"Yes. Cap has a free plan for personal use with no credit card required. Cap Pro adds unlimited shareable links, custom domains, password protected shares, viewer analytics and Cap AI.",
		},
		{
			question: "Can I record a single tab instead of my whole screen?",
			answer:
				"Yes. Cap lets you choose a specific Chrome tab, an individual application window, or your entire desktop before you start recording, so you only capture what you want to show.",
		},
		{
			question: "Who can watch my recording?",
			answer:
				"Share the link with the people you want to watch it, or invite specific viewers by email without adding them to your organization. Cap Pro adds password protected shares.",
		},
		{
			question: "Can I record my webcam and screen at the same time?",
			answer:
				"Yes. When recording a Chrome tab on a page where Chrome allows extension overlays, the Cap Chrome extension can show a webcam overlay on the recorded tab, and it can also record the camera on its own. For editable screen-and-camera layouts across any app or display, Cap Desktop Studio Mode records both and lets you switch scenes in the editor, including camera only, split screen and hidden camera.",
		},
		{
			question: "Can I record in other Chromium-based browsers?",
			answer:
				"Yes. Cap can record your screen straight from the browser in the Cap dashboard, and Chrome and other Chromium-based browsers are recommended for it. For a native app, Cap Desktop runs on macOS, Windows and Linux.",
		},
	],

	cta: {
		title: "Start recording in Chrome for free",
		subtitle:
			"Add Cap from the Chrome Web Store and record a tab, a window, the full screen, or your camera.",
		buttonText: "Add to Chrome",
		buttonHref: CAP_CHROME_EXTENSION_URL,
		buttonTarget: "_blank",
		buttonIcon: (
			<Image
				src="/logos/browsers/google-chrome.svg"
				width={20}
				height={20}
				alt=""
				className="mr-2 size-5 shrink-0"
			/>
		),
		secondaryButtonText: "Download Desktop App",
		secondaryButtonHref: "/download",
	},
};

export const GoogleChromeScreenRecorderPage = () => {
	return <SeoPageTemplate content={googleChromeScreenRecorderContent} />;
};
