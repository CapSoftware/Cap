export const howToRecordAZoomMeetingContent = {
	slug: "how-to-record-a-zoom-meeting",
	title: "How to record a Zoom meeting",
	description:
		"Open Cap, pick the Zoom window, turn on your microphone and Record System Audio, and click Start Recording. Here is how to record a Zoom meeting on a Mac or Windows PC, then edit it or share a link.",
	seoTitle: "How to record a Zoom meeting | Cap",
	seoDescription:
		"Record a Zoom meeting on a Mac or Windows PC with Cap, then export an MP4 or share a link.",
	publishedAt: "2026-12-04",
	category: "Tutorials",
	author: "Cap Team",
	tags: ["Screen Recording", "Zoom", "System Audio", "Tutorials"],
	gradientColors: ["#dbeafe", "#bfdbfe", "#93c5fd"],

	heroTLDR:
		"To record a Zoom meeting on a Mac or Windows PC, open Cap, choose Window and pick the Zoom meeting window, choose your microphone, switch No System Audio to Record System Audio, and click Start Recording. Your voice and everyone else on the call are recorded together, and when you stop you can edit the recording, export an MP4 or share a link. Cap is free for personal use.",

	methods: [
		{
			title: "Record a Zoom meeting with Cap",
			description:
				"Cap is an open source screen recorder with instant share links. It records the Zoom window or your whole screen, your microphone and the sound your computer plays, so the whole call lands in one recording you can edit and share.",
			steps: [
				{
					title: "Step 1: Install Cap and allow access",
					content:
						'Download Cap from <a href="/download">cap.so/download</a>. It runs on macOS 12.3 or later, and on 64-bit Windows 10 version 1903 or later, including Windows 11. Recording system audio on a Mac needs macOS 13 or later. To give Cap permission there, choose Apple menu > System Settings, click <strong>Privacy & Security</strong>, then click <strong>Screen & System Audio Recording</strong> (called <strong>Screen Recording</strong> on macOS Ventura 13) and turn Cap on.',
				},
				{
					title: "Step 2: Choose Studio or Instant",
					content: `
            <ul>
              <li><strong>Studio</strong> records to your computer and opens the editor when you stop. Pick it for a full meeting you want to trim, caption or export. Studio Mode with the full editor is included on the free plan.</li>
              <li><strong>Instant</strong> uploads while you record, so the share link is ready the moment you stop. The free plan includes 25 shareable links a month, each up to 5 minutes long. Cap Pro has no limit on the number or length of shareable links, and Instant Mode records at up to 4K on Cap Pro.</li>
            </ul>
          `,
				},
				{
					title: "Step 3: Pick the meeting and your audio",
					content: `
            <ol>
              <li>Under <strong>Choose a capture source</strong>, pick <strong>Window</strong> and choose the Zoom meeting window. Pick <strong>Display</strong> instead to record everything on your screen, including other apps you show during the call.</li>
              <li>Choose your microphone so your own voice is recorded.</li>
              <li>Switch <strong>No System Audio</strong> to <strong>Record System Audio</strong>. This records the sound your computer plays, which is how everyone else on the call gets into the recording.</li>
              <li>Tell everyone on the call that you are recording, then click <strong>Start Recording</strong>. When the meeting ends, click <strong>Stop Recording</strong>.</li>
            </ol>
            <p>Wear headphones if you can, so your microphone picks up your voice rather than the call playing through your speakers. Cap records in fragments that can be recovered after a crash or power loss, and this is on by default.</p>
          `,
				},
				{
					title: "Step 4: Edit, export or share",
					content: `
            <p>In Studio Mode, the editor opens when you stop.</p>
            <ul>
              <li>Edit the meeting by editing its transcript, remove filler words and shorten pauses. You can also split, delete and speed up clips.</li>
              <li>Blur or black out private areas, such as a chat panel or a document you did not mean to show.</li>
              <li>Add captions, which are generated on your own computer after a one-time model download.</li>
            </ul>
            <p>Then open <strong>Export</strong> and choose <strong>Export to File</strong>, <strong>Export to Clipboard</strong> or <strong>Create shareable link</strong>.</p>
            <ul>
              <li>Files export as MP4 at up to 4K and 60 frames per second.</li>
              <li>A shareable link can be public, private to signed-in viewers with access, or password protected. Viewers can leave timestamped comments and reactions.</li>
              <li>Cap transcribes uploaded recordings automatically, so the share page has captions and a transcript. On Cap Pro, Cap AI writes a title, a summary and clickable chapters.</li>
            </ul>
          `,
				},
			],
		},
		{
			title: "Screen record a Zoom meeting for your team",
			description:
				"For a work call, two more choices matter: how much of the screen to capture, and where the recording goes when you stop.",
			steps: [
				{
					title: "Capture only the part you need",
					content: `
            <p>Under <strong>Choose a capture source</strong>, pick <strong>Area</strong> and select the part of the screen you want, such as a shared spreadsheet or a slide deck. If you record in Studio Mode and capture more than you need, crop the recording in the editor afterwards, with snapping to common aspect ratios.</p>
          `,
				},
				{
					title: "Share it with your team",
					content: `
            <p>Team workspaces are available on every Cap plan, including Free. Inside an organization, you can organize recordings into spaces and folders and keep each Zoom recording with the project it belongs to.</p>
            <p>For a team that shares meeting recordings as links, <a href="/pricing#pro">Cap Pro</a> is priced per user, and in a Cap organization its seats are assigned to individual members. It also adds viewer analytics, which show the views, comments and reactions each recording gets.</p>
          `,
				},
			],
		},
	],

	faqs: [
		{
			question: "Can you record a Zoom meeting?",
			answer:
				"Yes. With Cap on a Mac or Windows PC, pick the Zoom meeting window or your whole display, choose your microphone, switch No System Audio to Record System Audio and click Start Recording. Let everyone on the call know before you start.",
		},
		{
			question: "How do I record a Zoom meeting with audio?",
			answer:
				"In Cap, choose your microphone and switch No System Audio to Record System Audio before you click Start Recording, so you get your voice and everyone else on the call. On a Mac, recording system audio needs macOS 13 or later.",
		},
		{
			question: "How do I share a Zoom meeting recording?",
			answer:
				"Record the meeting in Studio Mode, then open Export and choose Export to File to save an MP4 you can send anywhere, or Create shareable link to share it as a link. The free plan includes 25 shareable links a month, each up to 5 minutes long, and Cap Pro has no limit on the number or length of shareable links.",
		},
		{
			question: "Can I get a transcript of a recorded Zoom meeting?",
			answer:
				"Cap transcribes uploaded recordings automatically in 25 languages and can detect the spoken language. In Studio Mode, captions are generated on your own computer after a one-time model download. On Cap Pro, Cap AI also writes a title, a summary and clickable chapters.",
		},
		{
			question: "Where are Cap recordings of a meeting stored?",
			answer:
				"Studio Mode records to your computer. Recordings can live in Cap Cloud, your own S3-compatible bucket, your Google Drive, or stay on your computer, and an organization can manage storage so every member's uploads go to the same place.",
		},
		{
			question: "Is Cap free for recording meetings?",
			answer:
				"Cap has a free plan for personal use with no credit card required. It includes Studio Mode with the full editor and 4K export at 60 fps. Commercial use of the official builds needs a Desktop License or Cap Pro, both listed on the <a href='/pricing'>pricing page</a>.",
		},
	],

	cta: {
		title: "Record your next Zoom meeting with Cap",
		description:
			"Pick the Zoom window or your whole screen, turn on your microphone and system audio, then export an MP4 or share a link.",
		buttonText: "Download Cap",
		buttonLink: "/download",
		subtitle: "Free for personal use • macOS, Windows and Linux • Open source",
	},

	relatedLinks: [
		{
			text: "how to screen record on any device",
			url: "/how-to-screen-record",
		},
		{
			text: "recording a Mac screen with system audio",
			url: "/blog/record-screen-mac-system-audio",
		},
		{
			text: "recording system audio on Windows 11",
			url: "/blog/windows-11-record-screen-system-audio-no-stereo-mix",
		},
	],
};
