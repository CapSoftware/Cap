export const howToRecordAPresentationOnPowerpointContent = {
	slug: "how-to-record-a-presentation-on-powerpoint",
	title: "How to record a presentation on PowerPoint",
	description:
		"In PowerPoint for Microsoft 365 on Windows, select Record, then Start recording, and select Export > Export Video when you're done. On a Mac, select Record in the top right corner. To record the whole talk with your camera, your voice and the sound your slides play, start your slide show and record it with Cap.",
	seoTitle: "How to record a PowerPoint presentation | Cap",
	seoDescription:
		"Record a PowerPoint presentation with the recorder built into PowerPoint, or record your slide show, camera and voice with Cap on a Mac or Windows PC, then export an MP4 or share a link.",
	publishedAt: "2026-12-26",
	category: "Tutorials",
	author: "Cap Team",
	tags: ["Screen Recording", "PowerPoint", "Presentations", "Tutorials"],
	gradientColors: ["#dbeafe", "#bfdbfe", "#93c5fd"],

	heroTLDR:
		"To record a presentation in PowerPoint for Microsoft 365 on Windows, select Record in the top bar next to the Share button, select Start recording and speak after the countdown, then select Stop. Select Export > Export Video to save an MP4 in the same folder as your presentation. On a Mac, select Record in the top right corner to open Recording Studio, then use Record > Export to video. To record the talk with Cap instead, start your slide show, choose the display it is on in Cap, pick your camera and microphone, and click Start recording. You get one recording you can edit, export as an MP4 or share as a link.",

	methods: [
		{
			title: "Record a presentation with the recorder built into PowerPoint",
			description:
				"Microsoft documents a recorder built into PowerPoint that captures your voice, ink gestures and your video presence, on the whole presentation or a single slide.",
			steps: [
				{
					content: `
            <p>In PowerPoint for Microsoft 365 on Windows:</p>
            <ol>
              <li>Open the presentation and select <strong>Record</strong> in the top bar, next to the <strong>Share</strong> and <strong>Present in Teams</strong> buttons. All recording tools are also on the <strong>Record</strong> tab of the ribbon.</li>
              <li>Turn your camera and microphone on or off with the icons at the top. If your slides have notes, PowerPoint shows them at the top of the screen so you can read them like a teleprompter.</li>
              <li>When you're ready, select <strong>Start recording</strong>. A countdown begins, then PowerPoint records.</li>
              <li>Pause as needed, or select <strong>Stop</strong> when you're done.</li>
              <li>Select <strong>Export</strong> > <strong>Export Video</strong>.</li>
            </ol>
            <p>Microsoft says the exported video is Full HD 1080p in MP4 format by default, saved in the same location as the presentation. It includes your recorded timings, narration, animations, transitions, media, ink and laser pointer gestures. PowerPoint doesn't record audio or video during transitions between slides, so let a transition finish before you start speaking.</p>
            <p>In PowerPoint for Mac, select <strong>Record</strong> in the top right corner, or <strong>Record</strong> > <strong>From Beginning</strong> or <strong>From Current Slide</strong>, to open Recording Studio. Exit with the Esc key or <strong>End show</strong>, then select <strong>Record</strong> > <strong>Export to video</strong>.</p>
            <p>In PowerPoint 2016 or 2019, on the <strong>Slide Show</strong> tab, click <strong>Record Slide Show</strong>, then <strong>Start Recording</strong>. That recording is saved inside the slides, not as a video file. To make one, select <strong>File</strong> > <strong>Export</strong> > <strong>Create a Video</strong>, choose a video quality, select <strong>Create Video</strong>, and choose <strong>MPEG-4 Video</strong> under <strong>Save as type</strong>. Microsoft notes that the higher the video quality, the larger the file size. The full steps are in Microsoft's articles on <a href="https://support.microsoft.com/en-us/powerpoint/training/record-a-slide-show-with-narration-and-slide-timings">recording a slide show with narration and slide timings</a> and <a href="https://support.microsoft.com/en-us/powerpoint/turn-your-presentation-into-a-video">turning your presentation into a video</a>.</p>
          `,
				},
			],
		},
		{
			title: "Record a PowerPoint presentation with Cap",
			description:
				"Cap is an open source screen recorder with instant share links. It records the display your slide show is on, your camera, your microphone and the sound your computer plays, in one recording that you can edit and share.",
			steps: [
				{
					title: "Step 1: Install Cap and allow access",
					content: `
            <p>Download Cap from <a href="/download">cap.so/download</a>. Cap Desktop runs on macOS 12.3 or later, with native builds for Apple silicon and Intel Macs, and on 64-bit Windows 10 version 1903 or later, including Windows 11. Recording system audio on a Mac needs macOS 13 or later.</p>
            <p>On a Mac, click <strong>Allow screen recording</strong> during setup so Cap can capture displays, windows and system audio, and <strong>Allow accessibility</strong> if prompted. If you skipped or revoked access, turn Cap back on in macOS System Settings, or System Preferences on macOS 12. Cap asks for microphone access on a Mac the first time you pick a microphone.</p>
            <p>Studio Mode works on your computer without a Cap account. To record in Instant Mode or create a shareable link, sign in to your Cap account.</p>
          `,
				},
				{
					title: "Step 2: Choose Studio or Instant",
					content: `
            <ul>
              <li><strong>Studio</strong> records to your computer. Pick it for a full talk, a course module or a recorded pitch you want to trim, caption or export. The free plan includes Studio Mode with the full editor and 4K export at 60 fps.</li>
              <li><strong>Instant</strong> uploads while you record and gives you a share link. The free plan includes 25 shareable links a month, each up to 5 minutes long, recorded at up to 720p, which suits a short deck walkthrough. Cap Pro has no limit on the number or length of shareable links and records Instant Mode at up to 4K, so a full presentation fits in one link.</li>
            </ul>
          `,
				},
				{
					title: "Step 3: Start your slide show and pick what to record",
					content: `
            <ol>
              <li>In PowerPoint, start your slide show.</li>
              <li>In Cap, under <strong>Choose a capture source</strong>, click <strong>Display</strong> and choose the display your slide show is on. If you use two displays, PowerPoint's Presenter View shows your current slide, the next slide and your speaker notes on the monitor you choose. Pick the other display in Cap, the one with your slides, and your notes stay out of the recording.</li>
              <li>Click the camera, which reads <strong>No camera</strong> until you pick one, and choose your webcam. Cap can blur your camera background. If you record in Instant Mode on two displays, drag the camera preview onto the display with your slides so it appears in the recording.</li>
              <li>Click the microphone, which reads <strong>No microphone</strong> until you pick one, and choose the microphone you speak into.</li>
              <li>If your slides play a video or sound, turn on the <strong>System audio</strong> switch. System audio records the sound your computer plays, together with your microphone.</li>
              <li>Click <strong>Start recording</strong>, present as you normally would, and click <strong>Stop recording</strong> after your last slide.</li>
            </ol>
            <p>Because Cap records the whole display, a live demo you switch to in another app on that display ends up in the same recording. Cap records in fragments that can be recovered after a crash or power loss, and this is on by default.</p>
            <p>To read from a script, click <strong>Open teleprompter</strong> before you click <strong>Start recording</strong>. On a Mac, the teleprompter window stays hidden from your recordings. On macOS, you can also draw on screen while recording with a pen, highlighter, arrows and rectangles to point at part of a slide.</p>
          `,
				},
				{
					title: "Step 4: Edit, export or share",
					content: `
            <p>In the Studio editor:</p>
            <ul>
              <li>Use scenes to switch between your slides and your camera, including camera only for an opening or closing, split screen, and hidden camera.</li>
              <li>Zoom in on a spot you choose, such as a chart or a line of small text.</li>
              <li>Edit the talk by editing its transcript, remove filler words and shorten pauses. You can also split, delete and speed up clips.</li>
              <li>Add captions, which are generated on your own computer after a one-time model download, and download them as SubRip (.srt) or WebVTT (.vtt) files.</li>
              <li>Export the screen, camera, microphone and system audio as separate files for use in another video editor.</li>
            </ul>
            <p>Then click <strong>Export</strong>, choose <strong>File</strong>, <strong>Clipboard</strong> or <strong>Shareable link</strong> under <strong>Destination</strong>, make sure <strong>MP4</strong> is selected under <strong>Format</strong> (the editor remembers the last format you used, so it can stay on GIF without audio), and click <strong>Export to file</strong>, <strong>Export to clipboard</strong> or <strong>Create shareable link</strong>.</p>
            <ul>
              <li>Cap exports MP4 video at 720p, 1080p or 4K, at 15, 30 or 60 frames per second.</li>
              <li>A shareable link can be public, private to signed-in viewers with access, or, on Cap Pro, password protected. You can invite specific viewers by email without adding them to your organization or using a Pro seat.</li>
              <li>Viewers can leave timestamped comments, replies and reactions on the recording, so feedback points to the exact moment in the talk.</li>
              <li>Cap can transcribe uploaded recordings for captions and a transcript on the share page. On Cap Pro, Cap AI writes a title, a summary and clickable chapters, and viewer analytics show views, comments and reactions.</li>
              <li>Public recordings can be embedded on any website with an iframe.</li>
            </ul>
          `,
				},
			],
		},
		{
			title: "Keep recorded presentations in one place for your team",
			description:
				"Team workspaces are available on every Cap plan, including Free.",
			steps: [
				{
					content: `
            <p>Inside an organization, recordings can be organized into spaces and folders, so a recorded deck sits next to the project it belongs to. Members join as an owner, an admin or a member. With the Cap Slack app, public Cap links open as inline players in Slack.</p>
            <p>An organization can manage storage centrally, so every member's uploads go to the same place. Cap Pro accounts and organizations can store recordings in their own S3-compatible bucket, or store new uploads in a private Cap folder in their own Google Drive.</p>
            <p>Cap Desktop is free for personal use, and commercial use of the official builds needs a Desktop License or Cap Pro. <a href="/pricing#pro">Cap Pro</a> is priced per user, and in a Cap organization its seats are assigned to individual members. It adds unlimited shareable links, custom domains, password protected shares, viewer analytics and Cap AI.</p>
          `,
				},
			],
		},
	],

	faqs: [
		{
			question: "How do I record a presentation on PowerPoint?",
			answer:
				"In PowerPoint for Microsoft 365 on Windows, select Record, then Start recording, and select Stop when you're done. Select Export > Export Video to save an MP4. On a Mac, select Record in the top right corner to open Recording Studio. To record your slide show, camera and voice in one recording with Cap, start the slide show, choose its display in Cap and click Start recording.",
		},
		{
			question: "Can I record a PowerPoint presentation with audio and video?",
			answer:
				"Yes. Microsoft says PowerPoint's recorder captures your voice, ink gestures and your video presence. In Cap, choose your camera and microphone before you click Start recording, and turn on System audio if your slides play a video or sound.",
		},
		{
			question: "How do I save a recorded PowerPoint presentation as an MP4?",
			answer:
				"In PowerPoint for Microsoft 365 on Windows, select Export > Export Video. Microsoft says the video is Full HD 1080p in MP4 format by default and is saved where the presentation is stored. In PowerPoint for Mac, select Record > Export to video. In Cap, click Export, make sure MP4 is selected under Format, and export at up to 4K and 60 frames per second.",
		},
		{
			question: "How do I record my presentation without showing my notes?",
			answer:
				"Present with two displays and use PowerPoint's Presenter View, which shows your current slide, the next slide and your speaker notes on the monitor you choose. In Cap, click Display and pick the other display, the one with your slides. On a Mac, you can also open Cap's teleprompter before you start recording and read your script from it, and it stays hidden from your recordings.",
		},
		{
			question: "Why is my narration missing between slides?",
			answer:
				"Microsoft says PowerPoint doesn't record audio or video during transitions between slides, and leaves a brief buffer of silence at the beginning and end of each slide. A Cap recording runs from Start recording to Stop recording, so you can keep talking as you move between slides.",
		},
		{
			question: "Can I record a presentation in PowerPoint for the web?",
			answer:
				"Microsoft says PowerPoint for the web doesn't support recording a slide show. You can record it with the Cap Chrome extension, which can record a browser tab, a window, the full screen, or the camera on its own, or with Cap Desktop on a Mac or Windows PC.",
		},
		{
			question:
				"How do I share a recorded presentation with people outside my company?",
			answer:
				"Create a shareable link in Cap and set it to public, private to signed-in viewers with access, or, on Cap Pro, password protected. You can invite specific viewers by email without adding them to your organization or using a Pro seat, and they can leave timestamped comments on the recording.",
		},
		{
			question: "How much does Cap cost for recording work presentations?",
			answer:
				"Cap has a free plan for personal use with no credit card required. Commercial use of the official builds needs a Desktop License or Cap Pro. Cap Pro costs $12, £12 or €12 per user per month billed monthly, or $8.16, £8.16 or €8.16 per user per month billed annually. The Desktop License costs $29, £29 or €29 per license per year, or a one-time $58, £58 or €58 for a license that never renews.",
		},
	],

	cta: {
		title: "Record your next presentation with Cap",
		description:
			"Start your slide show, pick its display, your camera and your microphone, then export an MP4 or share a link.",
		buttonText: "Download Cap",
		buttonLink: "/download",
		subtitle: "Free for personal use • macOS, Windows and Linux • Open source",
	},

	relatedLinks: [
		{
			text: "how to record a video on a PC",
			url: "/blog/how-to-record-a-video-on-pc",
		},
		{
			text: "how to record software tutorials",
			url: "/blog/how-to-record-software-tutorials",
		},
		{
			text: "how to record a Teams meeting",
			url: "/blog/how-to-record-a-teams-meeting",
		},
		{
			text: "how to screen record on any device",
			url: "/how-to-screen-record",
		},
	],
};
