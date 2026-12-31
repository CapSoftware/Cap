export const howToRecordATeamsMeetingContent = {
	slug: "how-to-record-a-teams-meeting",
	title: "How to record a Teams meeting",
	description:
		"In Teams, select More actions > Record in the meeting controls. To keep your own copy on a Mac or Windows PC, open Cap, pick the Teams window, choose your microphone, turn on System audio and click Start recording.",
	seoTitle: "How to record a Teams meeting | Cap",
	seoDescription:
		"Record a Microsoft Teams meeting with the Record button in Teams, or keep your own copy with Cap on a Mac or Windows PC, then export an MP4 or share a link.",
	publishedAt: "2026-12-17",
	category: "Tutorials",
	author: "Cap Team",
	tags: ["Screen Recording", "Microsoft Teams", "System Audio", "Tutorials"],
	gradientColors: ["#dbeafe", "#bfdbfe", "#93c5fd"],

	heroTLDR:
		"To record a Teams meeting in Teams itself, select More actions > Record in the meeting controls, choose your spoken language and what to record, then select Confirm. To keep your own copy on a Mac or Windows PC, open Cap, choose Window and pick the Teams meeting window, choose your microphone, turn on System audio and click Start recording. Your voice and everyone else on the call land in one recording you can edit, export as an MP4 or share as a link.",

	methods: [
		{
			title: "Record a Teams meeting with the Record button in Teams",
			description:
				"Microsoft documents a recorder built into Teams. It is available to people whose organization has turned recording on for them.",
			steps: [
				{
					content: `
            <ol>
              <li>In your meeting controls, select <strong>More actions</strong> > <strong>Record</strong>.</li>
              <li>Choose your spoken language and what you want to record, then select <strong>Confirm</strong>.</li>
              <li>To stop, select <strong>More actions</strong> > <strong>Recording</strong>, then choose <strong>Recording</strong> to stop the recording and live transcription.</li>
            </ol>
            <p>Microsoft says everyone in the meeting is notified automatically when recording starts. To record, you need one of the Office 365 or Microsoft 365 licenses Microsoft lists, recording turned on by an IT admin, and you can't be a guest or from another organization. For most meetings outside a channel, the recording is saved to the organizer's OneDrive. For channel meetings, it is saved to the team's SharePoint site. The full details are in Microsoft's article <a href="https://support.microsoft.com/en-us/office/record-a-meeting-in-microsoft-teams-34dfbe7f-b07d-4a27-b4c6-de62f1348c24">Record a meeting in Microsoft Teams</a>.</p>
          `,
				},
			],
		},
		{
			title: "Record a Teams meeting with Cap",
			description:
				"Cap is an open source screen recorder with instant share links. It records the Teams window or your whole screen, your microphone and the sound your computer plays, so the whole call lands in one recording on your own computer that you can edit and share.",
			steps: [
				{
					title: "Step 1: Install Cap and allow access",
					content: `
            <p>Download Cap from <a href="/download">cap.so/download</a>. Cap Desktop runs on macOS 12.3 or later, with native builds for Apple silicon and Intel Macs, and on 64-bit Windows 10 version 1903 or later, including Windows 11. Recording system audio on a Mac needs macOS 13 or later.</p>
            <p>To give Cap permission on a Mac, choose Apple menu > System Settings, click <strong>Privacy & Security</strong>, then click <strong>Screen & System Audio Recording</strong> (called <strong>Screen Recording</strong> on macOS Ventura 13) and turn Cap on. Cap asks for microphone access the first time you pick a microphone.</p>
          `,
				},
				{
					title: "Step 2: Choose Studio or Instant",
					content: `
            <ul>
              <li><strong>Studio</strong> records to your computer and opens the editor when you stop. Pick it for a full meeting you want to trim, caption or export. The free plan includes Studio Mode with the full editor and 4K export at 60 fps.</li>
              <li><strong>Instant</strong> uploads while you record, so the share link is ready the moment you stop. Pick it for a short update you want to paste into the meeting chat. The free plan includes 25 shareable links a month, each up to 5 minutes long, recorded at up to 720p. Cap Pro has no limit on the number or length of shareable links, and records Instant Mode at up to 4K.</li>
            </ul>
          `,
				},
				{
					title: "Step 3: Pick the Teams window and your audio",
					content: `
            <ol>
              <li>Under <strong>Choose a capture source</strong>, click <strong>Window</strong> and choose the Teams meeting window. If you joined in a browser, choose that browser window. Click <strong>Display</strong> instead to record everything on your screen, including a deck or document you present from another app.</li>
              <li>Click the microphone, which reads <strong>No microphone</strong> until you pick one, and choose the headset or microphone you use for the call.</li>
              <li>Turn on the <strong>System audio</strong> switch. This records the sound your computer plays, which is how everyone else on the call gets into the recording.</li>
              <li>On Windows, Cap records the sound from your default output device. In Teams, choose the same speaker or headset that Windows uses by default, then make a short test recording to check you can hear the call.</li>
              <li>Tell everyone on the call that you are recording, then click <strong>Start recording</strong>. When the meeting ends, click <strong>Stop recording</strong>.</li>
            </ol>
            <p>Wear headphones if you can, so your microphone picks up your voice rather than the call coming out of your speakers. Cap records in fragments that can be recovered after a crash or power loss, and this is on by default, which matters most in a long meeting.</p>
          `,
				},
				{
					title: "Step 4: Edit, export or share",
					content: `
            <p>In Studio Mode, the editor opens when you stop.</p>
            <ul>
              <li>Edit the meeting by editing its transcript, remove filler words and shorten pauses. You can also split, delete and speed up clips.</li>
              <li>Blur or black out private areas, such as the meeting chat or a document you did not mean to show.</li>
              <li>Add captions, which are generated on your own computer after a one-time model download.</li>
              <li>Export the screen, camera, microphone and system audio as separate files, so your voice and the rest of the call can be balanced on their own in another video editor.</li>
            </ul>
            <p>Then click <strong>Export</strong> and choose <strong>Export to file</strong>, <strong>Export to clipboard</strong> or <strong>Create shareable link</strong>.</p>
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
            <p>An organization can manage storage centrally, so every member's uploads go to the same place. Cap Pro organizations can store recordings in their own S3-compatible bucket, or store new uploads in a private Cap folder in their own Google Drive. Cap is SOC 2 Type II and ISO 27001 compliant, and its certifications, SOC 2 report requests and subprocessor list are at trust.cap.so.</p>
            <p>Cap Desktop is free for personal use, and commercial use of the official builds needs a Desktop License or Cap Pro. <a href="/pricing#pro">Cap Pro</a> is priced per user, and in a Cap organization its seats are assigned to individual members. It adds unlimited shareable links, custom domains, password protected shares, viewer analytics and Cap AI.</p>
          `,
				},
			],
		},
	],

	faqs: [
		{
			question: "Can you record a Teams meeting?",
			answer:
				"Yes. In Teams, select More actions > Record in the meeting controls. Microsoft lists who can use it: people with an eligible Office 365 or Microsoft 365 license and recording turned on by an IT admin, who aren't guests or from another organization. To keep your own copy on a Mac or Windows PC, record the Teams window with Cap, with your microphone and System audio turned on.",
		},
		{
			question: "How do I record a Teams meeting with audio from everyone?",
			answer:
				"In Cap, choose your microphone and turn on the System audio switch before you click Start recording. The microphone records your voice, and system audio records the sound your computer plays, which includes everyone else on the call. On a Mac, recording system audio needs macOS 13 or later. On Windows, Cap records your default output device, so have Teams play through that same speaker or headset.",
		},
		{
			question: "Where are Teams meeting recordings saved?",
			answer:
				"Microsoft says recordings made in Teams are saved to the meeting organizer's OneDrive for most meetings outside a channel, and to the team's SharePoint site for channel meetings. For where to look in Teams and what to check when a recording seems missing, read our guide to <a href='/blog/where-to-find-teams-recordings'>where to find Teams recordings</a>. A Cap recording made in Studio Mode is saved on your computer. Recordings can live in Cap Cloud, your own S3-compatible bucket, your Google Drive, or stay on your computer.",
		},
		{
			question: "Does Teams tell people a meeting is being recorded?",
			answer:
				"Microsoft says everyone in the meeting is notified automatically when you start recording in Teams, and that depending on your region you may need everyone's permission before you can record them. Whichever way you record, tell everyone on the call first.",
		},
		{
			question: "Can I get a transcript of a recorded Teams meeting?",
			answer:
				"Cap transcribes uploaded recordings automatically in 25 languages and can detect the spoken language. In Studio Mode, captions are generated on your own computer after a one-time model download, and you can edit the recording by editing its transcript. On Cap Pro, Cap AI also writes a title, a summary and clickable chapters.",
		},
		{
			question:
				"How do I share a Teams meeting recording with people outside my company?",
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
		title: "Record your next Teams meeting with Cap",
		description:
			"Pick the Teams window or your whole screen, turn on your microphone and System audio, then export an MP4 or share a link.",
		buttonText: "Download Cap",
		buttonLink: "/download",
		subtitle: "Free for personal use • macOS, Windows and Linux • Open source",
	},

	relatedLinks: [
		{
			text: "where to find Teams recordings",
			url: "/blog/where-to-find-teams-recordings",
		},
		{
			text: "how to screen record on any device",
			url: "/how-to-screen-record",
		},
		{
			text: "how to record a Zoom meeting",
			url: "/blog/how-to-record-a-zoom-meeting",
		},
		{
			text: "recording system audio on Windows 11",
			url: "/blog/windows-11-record-screen-system-audio-no-stereo-mix",
		},
	],
};
