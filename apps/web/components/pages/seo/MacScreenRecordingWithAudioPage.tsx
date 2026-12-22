import { Clapperboard, Zap } from "lucide-react";
import { SeoPageTemplate } from "../../seo/SeoPageTemplate";
import type { SeoPageContent } from "../../seo/types";

export const macScreenRecordingWithAudioContent: SeoPageContent = {
	title: "Record Your Mac Screen With Audio — System Sound and Mic, Built In",
	description:
		"Record your Mac screen with both system audio and microphone using Cap. The free, open-source fix for macOS's missing internal audio recording. No plugins, no setup — just press record.",

	featuresTitle: "Everything You Need for Mac Screen Recording with Audio",
	featuresDescription:
		"Cap solves the biggest frustration with Mac screen recording — capturing internal audio — and adds professional features on top",

	features: [
		{
			title: "System Audio Capture Built In",
			description:
				"macOS does not capture internal audio by default. Cap solves this natively — no BlackHole, no Loopback, no virtual audio drivers required. Enable system audio in Cap's settings and it records app sounds, music, and notification audio alongside your screen without any extra configuration.",
		},
		{
			title: "Microphone and System Audio Simultaneously",
			description:
				"Cap records your microphone and system audio at the same time in a single recording. Narrate your screen while keeping all the original application sounds — perfect for software tutorials, walkthroughs, and presentation recordings on Mac.",
		},
		{
			title: "Up to 4K at 60fps on macOS",
			description:
				"Cap is natively optimized for macOS and records at resolutions up to 4K at 60 frames per second. Every screen recording is sharp, smooth, and professional — ideal for Retina displays on MacBook Pro and iMac.",
		},
		{
			title: "Webcam Overlay While Recording",
			description:
				"Add a picture-in-picture webcam overlay to any Mac screen recording with audio. Record your face alongside your screen for a more personal, engaging experience — great for tutorials, product demos, and async video messages.",
		},
		{
			title: "Instant Shareable Links",
			description:
				"Stop recording on your Mac and Cap generates a shareable link immediately. No uploading, no file transfers. Paste the link anywhere and your viewers get instant access to the full recording with audio.",
		},
		{
			title: "Free with No Watermarks",
			description:
				"Cap's Studio Mode is completely free for personal use on Mac with no watermarks, no time limits, and no hidden fees. <a href='/free-screen-recorder'>Download Cap's free screen recorder</a> to start recording with audio on Mac today.",
		},
		{
			title: "AI-Generated Captions from Your Audio",
			description:
				"Cap automatically transcribes your screen recording audio into accurate captions. Whether you are recording a tutorial narration or capturing a presentation, captions are generated automatically — no manual effort required.",
		},
		{
			title: "Open Source and Privacy-First",
			description:
				"Cap is fully open-source and supports your own S3-compatible storage for complete data ownership. Your Mac screen recordings with audio stay private and under your control — always. <a href='/open-source-screen-recorder'>Learn more about Cap as open-source software</a>.",
		},
	],

	recordingModes: {
		title: "Two Ways to Record Your Mac Screen with Audio",
		description:
			"Cap adapts to whether you need a quick share or a polished production",
		modes: [
			{
				icon: <Zap fill="yellow" className="mb-4 size-8" strokeWidth={1.5} />,
				title: "Instant Mode",
				description:
					"Record your Mac screen with audio and get a shareable link the moment you stop. Perfect for quick demos, bug reports, and async team updates. Free plan includes recordings up to 5 minutes with built-in thread commenting.",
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
					"Completely free for personal use with no time limits. Records your Mac screen with audio at up to 4K quality with separate screen and webcam tracks for full editing control. Ideal for professional tutorials and polished product demos.",
			},
		],
	},

	guideSection: {
		title: "Does screen recording on a Mac record audio?",
		paragraphs: [
			"With Cap, yes. Cap records two kinds of sound on your Mac: system audio, which is the sound your Mac plays, and your voice from a microphone you choose. Record them together, or record system audio on its own.",
			"To record a call with both sides, turn on System audio and choose a microphone. The steps below set up both before you press record.",
		],
		steps: [
			"Open Cap and choose Studio or Instant. Studio records to your Mac and opens the editor when you stop. Instant uploads while you record, so the share link is ready the moment you stop.",
			"Choose Display, Window or Area to set what gets recorded.",
			"Click the microphone picker, which reads No microphone until you pick one, and choose your mic. The first time, Cap asks for permission to use your microphone.",
			"Turn on the System audio switch to record the sound your Mac plays, such as a video, an app or a call.",
			"Click Start recording, then click Stop recording when you are done.",
			"For a Studio recording, you can export the screen, camera, microphone and system audio as separate files for another video editor. In the export options, click More under Format, choose Separate tracks, then click Export tracks. Audio tracks are saved as WAV files at 48 kHz.",
		],
	},

	migrationGuide: {
		title: "How to Record Your Mac Screen with Audio Using Cap",
		steps: [
			"Download Cap for free from cap.so/download and install it on your Mac. Grant the required Screen Recording and Microphone permissions when prompted — these are needed to capture your display and audio.",
			"Open Cap from your menu bar. In the recording settings, toggle on Microphone and System Audio. You can enable one or both depending on whether you want narration, app sounds, or both in your recording.",
			"Choose your recording source — full screen, a specific window, or a custom region. Click the record button to begin capturing your Mac screen with audio immediately.",
			"When you are done, click Stop. Cap processes your recording and gives you a shareable link instantly, or you can export it as an MP4 file for use in editing software or local storage.",
		],
	},

	useCasesTitle: "Why People Record Mac Screen with Audio",
	useCasesDescription:
		"From tutorial creators to remote teams — here are the most common reasons Mac users need screen recording with audio",

	useCases: [
		{
			title: "Software Tutorials and Walkthroughs",
			description:
				"Create step-by-step tutorials where narration and application sounds both matter. Cap records your Mac screen with microphone and system audio so viewers hear exactly what you hear as you demonstrate software. New to it? Our <a href='/blog/record-screen-mac-system-audio'>step-by-step guide to screen recording on Mac with audio</a> walks through every click.",
		},
		{
			title: "Recording Video Calls and Presentations",
			description:
				"Capture Zoom calls, Google Meet sessions, or Keynote presentations in full — screen and audio together. Cap records system audio natively on Mac, so you never miss a word from participants or presenter.",
		},
		{
			title: "Bug Reports with Sound Context",
			description:
				"Some bugs involve audio — unexpected sounds, missing audio feedback, or broken voice responses. Recording Mac screen with audio gives your development team the full picture when you file a bug report.",
		},
		{
			title: "Async Team Communication",
			description:
				"Replace status meetings with short video updates recorded on your Mac. Share the link in Slack or email so your team can watch with full audio context on their own schedule. <a href='/solutions/remote-team-collaboration'>Learn how Cap supports remote teams</a>.",
		},
		{
			title: "Course and Educational Content",
			description:
				"Educators and course creators need Mac screen recordings with both narration and application audio for engaging lessons. Cap's Studio Mode is free for personal use with no time limits. <a href='/solutions/online-classroom-tools'>Learn how Cap supports educators</a>.",
		},
		{
			title: "Product Demos for Clients",
			description:
				"Record polished product walkthroughs with voiceover narration on your Mac and share them as links. Clients can watch with full audio and leave timestamped comments via Cap's built-in thread commenting.",
		},
	],

	faqsTitle: "Mac Screen Recording with Audio — FAQ",
	faqs: [
		{
			question:
				"Can I record Mac screen with both microphone and system audio?",
			answer:
				"Yes — with Cap you can record both microphone and system audio simultaneously on Mac. Before starting a recording, enable both audio sources in Cap's settings. Cap mixes or captures both tracks and includes them in your recording. This is ideal for tutorials where you narrate while application sounds play, or for recording video calls where you want to capture all participants.",
		},
		{
			question: "Is there a free way to record Mac screen with audio?",
			answer:
				"Yes. Cap is completely free for Mac screen recording with audio. Studio Mode has no time limits, no watermarks, and no fees. Instant Mode on the free plan supports recordings up to 5 minutes with shareable links. <a href='/free-screen-recorder'>Download Cap free</a> and start recording your Mac with audio today.",
		},
		{
			question: "Does Cap record Mac screen with audio in 4K?",
			answer:
				"Yes. Cap records your Mac screen at up to 4K resolution at 60fps while simultaneously capturing system audio and microphone input. This makes it suitable for professional tutorial creation, high-quality demos, and content production on Retina-display Macs.",
		},
		{
			question: "How do I share a Mac screen recording with audio?",
			answer:
				"With Cap, sharing is automatic. When you stop recording, Cap processes your Mac screen recording with audio and generates a shareable link in seconds. Copy the link and paste it anywhere — Slack, email, Notion, or a browser. Viewers get instant access without needing to download anything.",
		},
		{
			question: "Can I record a specific app window with audio on Mac?",
			answer:
				"Yes. Cap lets you record a specific application window on Mac while capturing that app's system audio along with your microphone. This is perfect for recording a single app's behavior without showing your full desktop, while still including all the relevant audio from that application.",
		},
	],

	video: {},

	cta: {
		title: "Record Your Mac Screen with Audio — Free",
		buttonText: "Download Cap Free for Mac",
		secondaryButtonText: "Try Instant Mode in Browser",
		secondaryButtonHref: "/signup?next=/dashboard/caps/record",
	},
};

export const MacScreenRecordingWithAudioPage = () => {
	return <SeoPageTemplate content={macScreenRecordingWithAudioContent} />;
};
