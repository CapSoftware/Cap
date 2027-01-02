export const whereToFindTeamsRecordingsContent = {
	slug: "where-to-find-teams-recordings",
	title: "Where to find Teams recordings",
	description:
		"Teams saves most meeting recordings to the organizer's OneDrive, and channel meeting recordings to the channel team's SharePoint site. You can also open one from the meeting chat.",
	seoTitle:
		"Where to find Teams recordings: chat, OneDrive and SharePoint | Cap",
	seoDescription:
		"Find a Microsoft Teams recording in the meeting chat, your Teams calendar, the organizer's OneDrive or the channel's SharePoint site, and keep your own copy with Cap.",
	publishedAt: "2026-12-23",
	category: "Tutorials",
	author: "Cap Team",
	tags: ["Microsoft Teams", "Meeting Recordings", "Tutorials"],
	gradientColors: ["#dbeafe", "#bfdbfe", "#93c5fd"],

	heroTLDR:
		"Teams saves most meeting recordings to the organizer's OneDrive, even if the organizer didn't attend. Channel meeting recordings go to the channel team's SharePoint site. To open one, look in the meeting chat, or in the channel conversation for a channel meeting, or open the past meeting in your Teams calendar. To keep your own copy, record the meeting with Cap: Studio recordings save to your computer, and Instant recordings upload while you record so you get a shareable link when you stop.",

	comparisonTable: {
		title: "Where Teams saves each recording",
		headers: ["Recording", "Where Microsoft says it is saved"],
		rows: [
			[
				"A meeting outside a channel, including Meet now, recurring meetings and meetings scheduled in Outlook",
				"The organizer's OneDrive, even if the organizer didn't attend",
			],
			[
				"A channel meeting",
				"The channel team's SharePoint site. The recording also shows up in the channel conversation.",
			],
			[
				"A meeting whose organizer has no OneDrive",
				"Each co-organizer's OneDrive in the order they are listed in the meeting options, until one has a OneDrive. If none does, the OneDrive of the person who started the recording, and if they have none either, temporary storage.",
			],
			[
				"A recording that could not upload",
				"Temporary storage for up to 21 days. Download it before then, or it is deleted.",
			],
		],
	},

	methods: [
		{
			title: "Find a Teams recording in Teams",
			description:
				"Microsoft documents three places in Teams and Microsoft 365 where a meeting recording shows up after the meeting.",
			steps: [
				{
					content: `
            <ol>
              <li>Open the meeting chat. Microsoft says the recording shows up in the meeting chat, or in the channel conversation if you met in a channel.</li>
              <li>Or open your Teams calendar and open the past meeting's details. Microsoft says you can find the meeting recording there too.</li>
              <li>Or look in your Microsoft 365 file lists. Microsoft says recordings are added to lists such as Shared with me, Recent and office.com, and that Microsoft 365 Search indexes them.</li>
            </ol>
            <p>Microsoft says everyone invited to a meeting outside a channel, apart from external participants, automatically gets a personally shared link to the recording, so it appears in their Shared with me list. In a meeting with more than 2,000 participants, Microsoft says some participants may not get access automatically and can ask the recording owner to add them. Guests and external attendees can view the recording only if it is shared with them directly.</p>
            <p>Microsoft covers this in <a href="https://support.microsoft.com/en-us/office/record-a-meeting-in-microsoft-teams-34dfbe7f-b07d-4a27-b4c6-de62f1348c24">Record a meeting in Microsoft Teams</a> and, for admins, in <a href="https://learn.microsoft.com/en-us/microsoftteams/tmr-meeting-recording-change">Teams meeting recording and transcript storage and permissions in OneDrive and SharePoint</a>.</p>
          `,
				},
			],
		},
		{
			title: "When a Teams recording seems to be missing",
			description:
				"Microsoft documents where a recording goes in each of these cases, and how to get it back.",
			steps: [
				{
					content: `
            <ul>
              <li><strong>You weren't the organizer.</strong> Microsoft stores most meeting recordings in the organizer's OneDrive and channel meeting recordings in the channel team's SharePoint site. Open it from the meeting chat, the channel conversation or Shared with me. In a meeting with more than 2,000 participants, Microsoft says some participants may not get access automatically and can ask the recording owner to add them.</li>
              <li><strong>It expired.</strong> Microsoft says your admin settings determine when a recording expires. The owner gets an email when it does, and then has up to 90 days to recover it from the recycle bin. Watching a recording doesn't change its expiration date.</li>
              <li><strong>It never reached OneDrive.</strong> If the upload fails, for example because the storage quota is full, Microsoft keeps the recording in temporary storage for up to 21 days, and the organizer must download it in that time. Microsoft puts the size of a one-hour recording at 400 MB.</li>
            </ul>
            <p>To keep a recording from expiring, you need edit permission, which the organizer and co-organizers get automatically. Open the recording on its video player page in the browser, select the expiration countdown beneath the video, and choose a new timeframe or <strong>Remove expiration</strong>.</p>
          `,
				},
			],
		},
		{
			title: "Keep your own copy with Cap",
			description:
				"Cap is an open source screen recorder with instant share links. When you record the Teams meeting with Cap, the recording is on your computer or behind a link you already have, whoever organized the meeting.",
			steps: [
				{
					title: "Step 1: Install Cap and allow access",
					content: `
            <p>Download Cap from <a href="/download">cap.so/download</a>. Cap Desktop runs on macOS 12.3 or later, with native builds for Apple silicon and Intel Macs, and on 64-bit Windows 10 version 1903 or later, including Windows 11. Recording system audio on a Mac needs macOS 13 or later. On a Mac, click <strong>Allow screen recording</strong> during setup so Cap can capture windows and system audio; if you skipped it, turn Cap on under Screen Recording permissions in macOS System Settings (or System Preferences on macOS 12). Cap asks for microphone access the first time you pick a microphone.</p>
          `,
				},
				{
					title: "Step 2: Pick the Teams window and your audio",
					content: `
            <ol>
              <li>Choose <strong>Studio</strong> to record the full meeting to your computer without signing in. You can also sign in to a Cap account and choose <strong>Instant</strong> to upload while you record and get a shareable link when you stop: the free plan includes 25 shareable links a month, each up to 5 minutes long at up to 720p, and Cap Pro removes the link and length limits and records at up to 4K.</li>
              <li>Under <strong>Choose a capture source</strong>, click <strong>Window</strong> and choose the Teams meeting window. If you joined in a browser, choose that browser window.</li>
              <li>Click the microphone, which reads <strong>No microphone</strong> until you pick one, and choose the headset or microphone you use for calls.</li>
              <li>Turn on the <strong>System audio</strong> switch to record the sound your computer plays as well as your microphone.</li>
              <li>Tell everyone on the call that you are recording, then click <strong>Start recording</strong>. When the meeting ends, click <strong>Stop recording</strong>.</li>
            </ol>
            <p>Studio Mode can capture at up to 240 fps on macOS and up to 120 fps on Windows, with 60 fps recommended. Cap records in fragments that can be recovered after a crash or power loss, and this is on by default, which matters most in a long meeting. For every option, read our guide to <a href="/blog/how-to-record-a-teams-meeting">recording a Teams meeting</a>.</p>
          `,
				},
				{
					title: "Step 3: Know where the recording is when you stop",
					content: `
            <ul>
              <li>A Studio recording is saved on your computer. In the editor, click <strong>Export</strong>, pick a destination and click <strong>Export to file</strong> for an MP4 at up to 4K and 60 frames per second, <strong>Export to clipboard</strong>, or (once signed in) <strong>Create shareable link</strong>, which on Cap Pro works for a meeting of any length.</li>
              <li>An Instant recording uploads while you record, so Cap gives you a shareable link to paste into the meeting chat when the recording finishes.</li>
              <li>Recordings can live in Cap Cloud or stay on your computer, and Cap Pro accounts (individually under <strong>Settings > Integrations</strong> in Cap Desktop, or centrally for an organization) can also store uploads in their own S3-compatible bucket or Google Drive.</li>
            </ul>
            <p>Each shared recording can be public, private to signed-in viewers with access, or, on Cap Pro, password protected, and you can invite specific viewers by email without adding them to your organization or using a Pro seat. Cap transcribes uploaded recordings automatically, so the share page can show captions and a transcript, along with timestamped comments and replies from viewers.</p>
          `,
				},
			],
		},
		{
			title: "Put meeting recordings where your team looks",
			description:
				"A recording is only useful if the people who missed the meeting can find it later.",
			steps: [
				{
					content: `
            <p>Team workspaces are available on every Cap plan, including Free. Inside an organization, recordings can be organized into spaces and folders, so a meeting recording sits next to the project it belongs to, and members join as an owner, an admin or a member. An organization can manage storage centrally, so every member's uploads go to the same place. With the Cap Slack app, Cap links open as inline players in Slack.</p>
            <p>Cap Desktop is free for personal use, and commercial use of the official builds needs a Desktop License or Cap Pro. <a href="/pricing#pro">Cap Pro</a> is priced per user, with seats assigned to members of a Cap organization. It has no limit on the number or length of shareable links, and Cap AI writes a title, a summary and clickable chapters for recordings, so a teammate can jump straight to the part of the meeting they need.</p>
          `,
				},
			],
		},
	],

	faqs: [
		{
			question: "Where do Teams recordings go?",
			answer:
				"Microsoft says most non-channel meeting recordings are stored in the meeting organizer's OneDrive, even if the organizer didn't attend, and channel meeting recordings are stored in the channel team's SharePoint site. The recording also shows up in the meeting chat, or in the channel conversation for a channel meeting.",
		},
		{
			question: "How do I find a Teams recording if I wasn't the organizer?",
			answer:
				"Open the meeting chat, where Microsoft says the recording shows up, or open the past meeting's details in your Teams calendar. For a meeting outside a channel, Microsoft says every invitee apart from external participants automatically gets a personally shared link, so the recording also appears in Shared with me. In a meeting with more than 2,000 participants, some may not get access automatically and can ask the recording owner to add them. Guests and external attendees can view it only if it is shared with them directly.",
		},
		{
			question: "Where are Teams channel meeting recordings saved?",
			answer:
				"Microsoft says channel meeting recordings are stored in the channel team's SharePoint site. The recording also shows up in the channel conversation, so you can open it from there.",
		},
		{
			question: "Why can't I find my Teams recording?",
			answer:
				"It may be in someone else's OneDrive, because most meeting recordings are stored in the organizer's OneDrive. It may also have expired, in which case the owner has up to 90 days to recover it from the recycle bin. If the upload to OneDrive or SharePoint failed, Microsoft keeps it in temporary storage for up to 21 days, and the organizer must download it in that time.",
		},
		{
			question: "Do Teams recordings expire?",
			answer:
				"Microsoft says your admin settings determine when a recording expires. Anyone with edit permission, which includes the organizer and co-organizers, can open the recording on its video player page, select the expiration countdown beneath the video and choose a new timeframe or Remove expiration.",
		},
		{
			question: "Where does Cap save a recording of a Teams meeting?",
			answer:
				"Studio Mode records to your computer, and from the editor you can export an MP4, copy it to the clipboard or (once signed in) create a shareable link. Instant Mode uploads while you record so you get a shareable link when the recording finishes. Recordings can live in Cap Cloud or stay on your computer, and Cap Pro accounts (individually under Settings > Integrations in Cap Desktop, or centrally for an organization) can also store uploads in their own S3-compatible bucket or Google Drive.",
		},
		{
			question: "How can my team keep meeting recordings in one place?",
			answer:
				"Team workspaces are available on every Cap plan, including Free. Inside an organization, recordings can be organized into spaces and folders, and the organization can manage storage centrally so every member's uploads go to the same place.",
		},
	],

	cta: {
		title: "Record your next Teams meeting with Cap",
		description:
			"Pick the Teams window, turn on your microphone and System audio, then keep the recording on your computer or share a link.",
		buttonText: "Download Cap",
		buttonLink: "/download",
		subtitle: "Free for personal use • macOS, Windows and Linux • Open source",
	},

	relatedLinks: [
		{
			text: "how to record a Teams meeting",
			url: "/blog/how-to-record-a-teams-meeting",
		},
		{
			text: "how to screen record on any device",
			url: "/how-to-screen-record",
		},
		{
			text: "recording system audio on Windows 11",
			url: "/blog/windows-11-record-screen-system-audio-no-stereo-mix",
		},
	],
};
