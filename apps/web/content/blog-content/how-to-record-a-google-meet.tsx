export const howToRecordAGoogleMeetContent = {
	slug: "how-to-record-a-google-meet",
	title: "How to record a Google Meet",
	description:
		"In Google Meet, click Meeting tools, then Recording, then Start recording. To keep your own copy on a Mac or Windows PC, open Cap, pick the window your Meet call is in, choose your microphone, turn on System audio and click Start recording.",
	seoTitle: "How to record a Google Meet | Cap",
	seoDescription:
		"Record a Google Meet call with the recorder built into Meet, or keep your own copy with Cap on a Mac or Windows PC, then export an MP4 or share a link.",
	publishedAt: "2026-12-25",
	category: "Tutorials",
	author: "Cap Team",
	tags: ["Screen Recording", "Google Meet", "System Audio", "Tutorials"],
	gradientColors: ["#dbeafe", "#bfdbfe", "#93c5fd"],

	heroTLDR:
		"To record a Google Meet call in Meet itself, click Meeting tools at the bottom right, choose Recording, click Start recording, then click Start in the pop-up. Google saves the recording to the meeting organizer's Google Drive. To keep your own copy on a Mac or Windows PC, open Cap, choose Window and pick the browser window your Meet call is in, choose your microphone, turn on System audio and click Start recording. You get one recording you can edit, export as an MP4 or share as a link.",

	methods: [
		{
			title: "Record a Google Meet with the recorder built into Meet",
			description:
				"Google documents a recorder built into Meet. It works on the Google Workspace editions and Google One plans in Google's list, on a computer or an Android device.",
			steps: [
				{
					content: `
            <ol>
              <li>Start or join the meeting in Google Meet.</li>
              <li>At the bottom right, click <strong>Meeting tools</strong>, then <strong>Recording</strong>.</li>
              <li>Click <strong>Start recording</strong>, then click <strong>Start</strong> in the pop-up.</li>
              <li>To stop, go back to <strong>Meeting tools</strong> > <strong>Recording</strong>, click <strong>Stop recording</strong>, then click <strong>Stop recording</strong> in the pop-up.</li>
            </ol>
            <p>Google says participants get a notification when the recording starts or stops, and a <strong>Capturing</strong> badge appears at the top right of the Meet window for everyone. Recordings include the active speaker and anything presented, and stop automatically after 8 hours in total. They are saved in the meeting organizer's Google Drive, in the "Google Meet" folder, and an email with the recording link goes to the organizer and to the person who started the recording.</p>
            <p>On a Google Workspace account, an administrator must turn on recording for you, and participants can only record if the host has permission to record. The full list of plans and settings is in <a href="https://support.google.com/meet/answer/9308681">Google's Meet help article on recording a video meeting</a>.</p>
          `,
				},
			],
		},
		{
			title: "Record a Google Meet with Cap",
			description:
				"Cap is an open source screen recorder with instant share links. It records the window your Meet call is in or your whole screen, your microphone and the sound your computer plays, in one recording that you can edit and share.",
			steps: [
				{
					title: "Step 1: Install Cap and allow access",
					content: `
            <p>Download Cap from <a href="/download">cap.so/download</a>. Cap Desktop runs on macOS 12.3 or later, with native builds for Apple silicon and Intel Macs, and on 64-bit Windows 10 version 1903 or later, including Windows 11. Recording system audio on a Mac needs macOS 13 or later.</p>
            <p>To give Cap permission on a Mac, choose Apple menu > System Settings, click <strong>Privacy & Security</strong>, then click <strong>Screen & System Audio Recording</strong> and turn Cap on. Cap asks for microphone access the first time you pick a microphone.</p>
            <p>Studio Mode works on your computer without a Cap account. To record in Instant Mode or create a shareable link, sign in to your Cap account.</p>
          `,
				},
				{
					title: "Step 2: Choose Studio or Instant",
					content: `
            <ul>
              <li><strong>Studio</strong> records to your computer and opens the editor when you stop. Pick it for a full meeting you want to trim, caption or export. The free plan includes Studio Mode with the full editor and 4K export at 60 fps.</li>
              <li><strong>Instant</strong> uploads while you record, so the share link is ready the moment you stop. The free plan includes 25 shareable links a month, each up to 5 minutes long, recorded at up to 720p, which suits a short recap after the call. Cap Pro has no limit on the number or length of shareable links and records Instant Mode at up to 4K, so a whole meeting can have its link ready when the call ends.</li>
            </ul>
            <p>Studio Mode records at 60 fps by default, the recommended <strong>Frame rate</strong> setting.</p>
          `,
				},
				{
					title: "Step 3: Pick the Meet window and your audio",
					content: `
            <ol>
              <li>Under <strong>Choose a capture source</strong>, click <strong>Window</strong> and choose the browser window your Meet call is in. Click <strong>Display</strong> instead to record everything on your screen, including slides or a document you present from another app, or <strong>Area</strong> to record a part of the screen you select.</li>
              <li>Click the microphone, which reads <strong>No microphone</strong> until you pick one, and choose the headset or microphone you use for the call.</li>
              <li>Turn on the <strong>System audio</strong> switch. System audio records the sound your computer plays, together with your microphone.</li>
              <li>Tell everyone on the call that you are recording, then click <strong>Start recording</strong>. When the meeting ends, click <strong>Stop recording</strong>.</li>
            </ol>
            <p>Cap records in fragments that can be recovered after a crash or power loss, and this is on by default, which matters most in a long meeting.</p>
          `,
				},
				{
					title: "Step 4: Edit, export or share",
					content: `
            <p>In Studio Mode, the editor opens when you stop.</p>
            <ul>
              <li>Edit the meeting by editing its transcript, remove filler words and shorten pauses. You can also split, delete and speed up clips.</li>
              <li>Blur or black out private areas, such as the meeting chat or a document you did not mean to show.</li>
              <li>Add captions, which are generated on your own computer after a one-time model download, and download them as SubRip (.srt) or WebVTT (.vtt) files.</li>
              <li>Export the screen, camera, microphone and system audio as separate files for use in another video editor.</li>
            </ul>
            <p>Then click <strong>Export</strong>, choose <strong>File</strong>, <strong>Clipboard</strong> or <strong>Shareable link</strong> under Destination, and click <strong>Export to file</strong>, <strong>Export to clipboard</strong> or <strong>Create shareable link</strong>.</p>
            <ul>
              <li>Files export as MP4 at up to 4K and 60 frames per second.</li>
              <li>A shareable link can be public, private to signed-in viewers with access, or password protected. You can invite specific viewers by email without adding them to your organization or using a Pro seat.</li>
              <li>Viewers can leave timestamped comments, replies and reactions on the recording.</li>
              <li>Cap transcribes uploaded recordings automatically, so the share page has captions and a transcript. On Cap Pro, Cap AI writes a title, a summary and clickable chapters.</li>
            </ul>
          `,
				},
			],
		},
		{
			title: "Keep meeting recordings in one place for your team",
			description:
				"Recordings of work meetings are most useful when the rest of the team can find them.",
			steps: [
				{
					content: `
            <p>Team workspaces are available on every Cap plan, including Free. Inside an organization, recordings can be organized into spaces and folders, so a meeting recording sits next to the project it belongs to. Members join as an owner, an admin or a member.</p>
            <p>An organization can manage storage centrally, so every member's uploads go to the same place. If your team already works in Google Drive, Cap Pro accounts and organizations can store new uploads in a private Cap folder in their own Drive, or in their own S3-compatible bucket. Cap is SOC 2 Type II and ISO 27001 compliant, and its certifications, SOC 2 report requests and subprocessor list are at trust.cap.so.</p>
            <p>Cap Desktop is free for personal use, and commercial use of the official builds needs a Desktop License or Cap Pro. <a href="/pricing#pro">Cap Pro</a> is priced per user, and in a Cap organization its seats are assigned to individual members. It adds unlimited shareable links, custom domains, password protected shares, viewer analytics and Cap AI.</p>
          `,
				},
			],
		},
	],

	faqs: [
		{
			question: "Can you record a Google Meet?",
			answer:
				"Yes. In Meet, click Meeting tools, then Recording, then Start recording. Google lists the Google Workspace editions and Google One plans that can record, and says you can only record a meeting on a computer or an Android device. To keep your own copy on a Mac or Windows PC, record the Meet window with Cap, with your microphone and System audio turned on.",
		},
		{
			question: "Why can't I record in Google Meet?",
			answer:
				"Google says recording needs an eligible plan, and on a Google Workspace account an administrator must turn on recording for you. Participants can only record if the host has permission to record, and you can only record on a computer or an Android device. To keep your own copy on a Mac or Windows PC, record the Meet window with Cap and tell everyone on the call first.",
		},
		{
			question: "Where do Google Meet recordings go?",
			answer:
				'Google says Meet recordings are saved in the meeting organizer\'s Google Drive, in the "Google Meet" folder, and an email with the recording link goes to the organizer and to the person who started the recording. A Cap recording made in Studio Mode is saved on your computer. Recordings can live in Cap Cloud, your own S3-compatible bucket, your Google Drive, or stay on your computer.',
		},
		{
			question: "How do I record my voice and the meeting audio?",
			answer:
				"In Cap, choose your microphone and turn on the System audio switch before you click Start recording. The microphone records your voice, and system audio records the sound your computer plays. On a Mac, recording system audio needs macOS 13 or later.",
		},
		{
			question: "Does Google Meet tell people a meeting is being recorded?",
			answer:
				"Google says participants get a notification when a Meet recording starts or stops, and a Capturing badge appears at the top right of the Meet window for everyone. Whichever way you record, tell everyone on the call first.",
		},
		{
			question: "Can I get a transcript of a recorded Google Meet?",
			answer:
				"Cap transcribes uploaded recordings automatically in 25 languages and can detect the spoken language. In Studio Mode, captions are generated on your own computer after a one-time model download, you can download them as .srt or .vtt files, and you can edit the recording by editing its transcript. On Cap Pro, Cap AI also writes a title, a summary and clickable chapters.",
		},
		{
			question:
				"How do I share a Google Meet recording with people outside my company?",
			answer:
				"Create a shareable link in Cap and set it to public, private to signed-in viewers with access, or password protected. You can invite specific viewers by email without adding them to your organization or using a Pro seat.",
		},
		{
			question: "How much does Cap cost for recording work meetings?",
			answer:
				"Cap has a free plan for personal use with no credit card required. Commercial use of the official builds needs a Desktop License or Cap Pro. Cap Pro costs $12, £12 or €12 per user per month billed monthly, or $8.16, £8.16 or €8.16 per user per month billed annually. The Desktop License costs $29, £29 or €29 per license per year, or a one-time $58, £58 or €58 for a license that never renews.",
		},
	],

	cta: {
		title: "Record your next Google Meet with Cap",
		description:
			"Pick the Meet window or your whole screen, turn on your microphone and System audio, then export an MP4 or share a link.",
		buttonText: "Download Cap",
		buttonLink: "/download",
		subtitle: "Free for personal use • macOS, Windows and Linux • Open source",
	},

	relatedLinks: [
		{
			text: "how to record a Zoom meeting",
			url: "/blog/how-to-record-a-zoom-meeting",
		},
		{
			text: "how to record a Teams meeting",
			url: "/blog/how-to-record-a-teams-meeting",
		},
		{
			text: "how to screen record on any device",
			url: "/how-to-screen-record",
		},
		{
			text: "saving recordings to your own Google Drive",
			url: "/google-drive-screen-recorder",
		},
	],
};
