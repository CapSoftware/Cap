export const howToRecordSoftwareTutorialsContent = {
	slug: "how-to-record-software-tutorials",
	title: "How to record software tutorials and training videos for your team",
	description:
		"Record in Cap's Studio Mode, cut mistakes by editing the transcript, add zooms and captions, then share a link your team can comment on. Here is the whole workflow on a Mac or Windows PC.",
	seoTitle: "How to record software tutorials for your team | Cap",
	seoDescription:
		"Plan, record, edit and share software tutorials and training videos with Cap on Mac or Windows, with zooms that follow your cursor, captions, transcript editing and shared spaces.",
	publishedAt: "2026-12-04",
	category: "Tutorials",
	author: "Cap Team",
	tags: ["Screen Recording", "Tutorials", "Training", "Onboarding"],
	gradientColors: ["#dbeafe", "#bfdbfe", "#93c5fd"],

	heroTLDR:
		"To record a software tutorial for your team, open Cap, choose Studio, pick the app's window and your microphone, and click Start Recording. When you stop, the editor opens: cut mistakes by deleting words from the transcript, add zooms that follow your cursor, generate captions on your own computer, then choose Create shareable link. Teammates and customers leave timestamped comments right on the video, and you keep it with the rest of your training videos in a shared space. For a quick answer to one question, record in Instant Mode instead, and the link is ready the moment you stop. Team workspaces are on every Cap plan, including Free.",

	methods: [
		{
			title: "Plan a tutorial that covers one task",
			description:
				"A tutorial that teaches one task is quicker to record, quicker to fix and easier to find later. Decide what the viewer should be able to do when it ends, then set Cap up once so every recording arrives in the editor with what you need.",
			steps: [
				{
					title: "Write down the task and the clicks",
					content: `
            <p>Name the video after the task, such as "Submit an expense report" or "Add a user to the admin panel", and list the clicks in order. If one part of the process changes often, give it its own short video, so you only re-record that part when it changes.</p>
            <p>Record in a test account with sample data, so no real customer names or private details end up on screen.</p>
            <p>If you prefer to read from a script, open <strong>Teleprompter</strong> in the Cap window. The teleprompter window stays hidden from your recordings, so you can read your lines while you work in the app.</p>
          `,
				},
				{
					title: "Turn on the settings tutorials need",
					content: `
            <p>Open <strong>Settings</strong> &gt; <strong>General</strong> and check these before you record:</p>
            <ul>
              <li><strong>Custom cursor capture (Studio)</strong> captures the cursor separately, so you can change its size and smoothing in the editor.</li>
              <li><strong>Auto zoom on clicks</strong> adds zoom segments around your clicks in Studio recordings, so the viewer sees the button you pressed.</li>
              <li><strong>Capture keyboard presses</strong> records the keys you press, so you can show them as keyboard overlays in the editor. Turn it on when the tutorial teaches shortcuts.</li>
            </ul>
          `,
				},
			],
		},
		{
			title: "Record the tutorial in Studio Mode",
			description:
				"Studio Mode records to your computer and opens the editor when you stop. Use it for tutorials people will watch more than once. Studio Mode with the full editor is included on the free plan.",
			steps: [
				{
					title: "Install Cap on your Mac or Windows PC",
					content:
						'Download Cap from <a href="/download">cap.so/download</a>. It runs on macOS 12.3 or later, with native builds for Apple silicon and Intel Macs, and on 64-bit Windows 10 version 1903 or later, including Windows 11. There is a Linux build too. The steps below are the same on a Mac and a Windows PC except where noted.',
				},
				{
					title: "Pick the app, your voice and your camera",
					content: `
            <ol>
              <li>Choose <strong>Studio</strong>.</li>
              <li>Under <strong>Choose a capture source</strong>, pick <strong>Window</strong> and choose the app you are teaching. Pick <strong>Display</strong> to record the whole screen when the task moves between apps, or <strong>Area</strong> to drag out one part of it.</li>
              <li>Choose your microphone. If the app plays sounds the viewer needs to hear, switch <strong>No System Audio</strong> to <strong>Record System Audio</strong>. On a Mac, recording system audio needs macOS 13 or later.</li>
              <li>Pick a camera if you want to appear in the video. Cap can blur the background behind you or remove it.</li>
              <li>Click <strong>Start Recording</strong>. When the task is done, click <strong>Stop Recording</strong>.</li>
            </ol>
          `,
				},
				{
					title: "Keep going when you make a mistake",
					content: `
            <p>If you click the wrong thing or lose a sentence, stop talking for a moment, then say it again and carry on. You can cut the first attempt in the editor.</p>
            <p>On a Mac, when you record a display or an area, you can draw on screen while you record, with a pen, highlighter, arrows and rectangles. On a Mac or Windows PC, the editor can add arrows, boxes, circles and highlights after you record.</p>
            <p>Cap records in fragments that can be recovered after a crash or power loss, and this is on by default.</p>
          `,
				},
			],
		},
		{
			title: "Cut mistakes, add zooms and captions",
			description:
				"The editor opens as soon as you stop a Studio recording. These are the edits that make a tutorial easy to follow.",
			steps: [
				{
					title: "Cut mistakes by editing the transcript",
					content: `
            <p>In the Studio editor you can edit the video by editing its transcript.</p>
            <ul>
              <li>The first time, <strong>Transcript</strong> asks you to download a transcription model. Click the download button, and when it finishes, click <strong>Transcribe</strong>. The model only downloads once.</li>
              <li>When the words appear, select the ones you want gone and press Delete to cut them from the video, which is how the first attempt at a sentence disappears.</li>
              <li>Click <strong>Clean up</strong> to remove filler words and shorten pauses.</li>
            </ul>
            <p>On the timeline you can also split, delete, merge, mute and change the speed of clips, for example to speed through a page that takes a while to load.</p>
          `,
				},
				{
					title: "Add zooms that follow your cursor",
					content: `
            <p>If <strong>Auto zoom on clicks</strong> was on, the Zoom track already has a zoom around each click. Select a zoom segment to change it:</p>
            <ul>
              <li><strong>Auto</strong> follows your cursor around the screen, which suits a viewer watching you fill in a form.</li>
              <li><strong>Manual</strong> stays on a fixed spot you pick, which suits a single setting or menu.</li>
            </ul>
          `,
				},
				{
					title: "Add captions",
					content: `
            <p>Open the <strong>Captions</strong> tab. If you have not downloaded a model yet, click the download button first, then click <strong>Generate Captions</strong>. Captions are generated on your own computer.</p>
            <p>Pick a style such as Classic, Highlight, Karaoke, Minimal or Pop. To put the captions on a help page or in a course, download them as <strong>SubRip (.srt)</strong> or <strong>WebVTT (.vtt)</strong>.</p>
          `,
				},
				{
					title: "Point things out and hide what is private",
					content: `
            <ul>
              <li>Add a <strong>Shape</strong> track for arrows, boxes, circles and highlights over the step you are explaining.</li>
              <li>Add a <strong>Text</strong> track for titles, such as the name of each part of the task.</li>
              <li>Add a <strong>Mask</strong> track to blur or black out private areas of the screen, such as an email address or an API key.</li>
              <li>If you captured keyboard presses, the <strong>Keyboard</strong> track shows the shortcuts you used on screen.</li>
              <li>If you recorded your camera, the <strong>Scene</strong> track switches between your screen, split screen and camera only, for example to open and close the video on your face.</li>
            </ul>
          `,
				},
				{
					title: "Export or share",
					content: `
            <p>Open <strong>Export</strong> and choose <strong>Export to File</strong>, <strong>Export to Clipboard</strong> or <strong>Create shareable link</strong>.</p>
            <ul>
              <li>Files export as MP4 at up to 4K and 60 frames per second, and the free plan includes 4K export at 60 fps. That suits a learning platform, a course or a slide deck.</li>
              <li>A GIF works well for a short clip inside written help docs.</li>
              <li>A shareable link gets the tutorial to your team with comments on the video.</li>
            </ul>
          `,
				},
			],
		},
		{
			title: "Answer a quick question in Instant Mode",
			description:
				"Instant Mode uploads while you record, so the share link is ready the moment you stop. Use it when a teammate or customer asks how to do something and a link beats a long written reply.",
			steps: [
				{
					title: "Record and send the link",
					content: `
            <ol>
              <li>Choose <strong>Instant</strong>.</li>
              <li>Pick a <strong>Display</strong>, <strong>Window</strong> or <strong>Area</strong> and your microphone, then click <strong>Start Recording</strong>.</li>
              <li>Show the answer, then click <strong>Stop Recording</strong>. The link is ready to paste into the chat or ticket.</li>
            </ol>
            <p>Instant Mode records at up to 720p on the free plan and up to 4K on Cap Pro. The free plan includes 25 shareable links a month, each up to 5 minutes long, and Cap Pro has no limit on the number or length of shareable links. When the same question keeps coming up, record a polished version in Studio Mode and add it to your team library.</p>
          `,
				},
			],
		},
		{
			title: "Share it so people can watch and ask questions",
			description:
				"A Cap link opens in the browser with the video, its transcript and a place for questions, so a new hire or a customer can learn from it without a meeting.",
			steps: [
				{
					title: "Choose who can watch",
					content: `
            <p>Each shared recording can be public, private to signed-in viewers with access, or password protected. You can invite specific viewers by email without adding them to your organization or using a Cap Pro seat, which works well for a customer or a contractor.</p>
          `,
				},
				{
					title: "Let viewers ask questions at the right moment",
					content: `
            <p>Viewers can leave timestamped comments, replies and emoji reactions on a shared recording, so a question about step three sits at step three. When the recording's owner has Cap Pro, signed-in viewers can also record a comment as video or audio, which helps when the answer is easier to show than to type.</p>
          `,
				},
				{
					title: "Help people find the part they need",
					content: `
            <p>Cap transcribes uploaded recordings automatically, so the share page has captions and a transcript. Cloud transcription supports 25 languages and can detect the spoken language. On Cap Pro, Cap AI also writes a title, a summary and clickable chapters, so a viewer can jump straight to the step they are stuck on.</p>
          `,
				},
				{
					title: "Put it where your team already looks",
					content: `
            <ul>
              <li>With the Cap Slack app, Cap links open as inline players in Slack.</li>
              <li>Recordings can be embedded on any website with an iframe, such as an internal wiki or a help center article.</li>
              <li>Organizations can set a brand color for the play button and progress bar on share pages and embeds, and Cap Pro organizations can serve share pages from their own custom domain.</li>
              <li>On Cap Pro, analytics show views, comments and reactions over 24 hours, 7 days, 30 days or all time, so you can see which tutorials get watched.</li>
            </ul>
          `,
				},
			],
		},
		{
			title: "Keep a team library in spaces and folders",
			description:
				"Inside a Cap organization, recordings can be organized into spaces and folders, so the tutorial for each tool is one click away. Team workspaces are on every Cap plan, including Free.",
			steps: [
				{
					title: "Invite your team",
					content: `
            <p>Invite the people who record tutorials and the people who watch them to your Cap organization. Organizations have three member roles: owner, admin and member.</p>
          `,
				},
				{
					title: "Create a space for each audience",
					content: `
            <p>In the Cap dashboard, click <strong>Create space</strong> next to <strong>Spaces</strong> and make one for each group that watches, such as new hire onboarding, customer help or a single team. Open a space and click <strong>Add videos</strong> to bring in recordings, and use <strong>New folder</strong> to group them by tool or by task.</p>
          `,
				},
				{
					title: "Keep storage and viewer settings in one place",
					content: `
            <p>An organization can manage storage centrally, so every member's uploads go to the same place. Cap Pro organizations can store recordings in their own S3-compatible bucket, or store new uploads in a private Cap folder in their own Google Drive. Organization settings can also turn comments, reactions, transcripts, captions, summaries or chapters off for the whole organization.</p>
            <p>For a team that records for work, <a href="/pricing#pro">Cap Pro</a> is priced per user, and in a Cap organization its seats are assigned to individual members. It adds unlimited shareable links, password protected shares, viewer analytics, custom domains and Cap AI to everything in the Desktop License.</p>
          `,
				},
			],
		},
	],

	faqs: [
		{
			question: "How do I record a software tutorial on my computer?",
			answer:
				"Open Cap, choose Studio, pick the app's window under Choose a capture source, choose your microphone and click Start Recording. When you click Stop Recording, the editor opens so you can cut mistakes, add zooms and captions, then export an MP4 or create a shareable link.",
		},
		{
			question: "How do I record a training video for employee onboarding?",
			answer:
				"Record each task as its own short video in Studio Mode, add captions and zooms in the editor, and choose Create shareable link. Then add the videos to an onboarding space in your Cap organization, so new hires can watch them and leave timestamped comments with their questions.",
		},
		{
			question: "How do I record software tutorials on Windows?",
			answer:
				"Install Cap on 64-bit Windows 10 version 1903 or later, including Windows 11. The steps are the same as on a Mac: choose Studio, pick a window, display or area, choose your microphone and click Start Recording.",
		},
		{
			question: "How do I cut mistakes out of a tutorial?",
			answer:
				"In the Studio editor you can edit the video by editing its transcript. The first time, download the transcription model and click Transcribe, then select the words you want gone and press Delete to cut them from the video. Clean up removes filler words and shortens pauses, and on the timeline you can split, delete and speed up clips.",
		},
		{
			question: "How do I add captions to a tutorial video?",
			answer:
				"Open the Captions tab in the Studio editor, download a model the first time, then click Generate Captions. Captions are generated on your own computer, with styles such as Classic, Highlight, Karaoke, Minimal and Pop. You can download them as SRT or VTT files.",
		},
		{
			question: "How do teammates ask questions about a tutorial?",
			answer:
				"Share the tutorial as a Cap link. Viewers can leave timestamped comments, replies and emoji reactions. When the recording's owner has Cap Pro, signed-in viewers can also record comments as video or audio.",
		},
		{
			question: "Can I record software tutorials for free?",
			answer:
				"Cap has a free plan for personal use with no credit card required. It includes Studio Mode with the full editor, 4K export at 60 fps, 25 shareable links a month of up to 5 minutes each, and team workspaces. Commercial use of the official Cap builds needs a Desktop License or Cap Pro.",
		},
		{
			question: "How much does Cap Pro cost for a team?",
			answer:
				"Cap Pro is priced per user. It costs $12 per user per month billed monthly, or $8.16 per user per month billed annually as a single yearly charge of $98 per user. Prices show in US dollars, British pounds or euros, and the number is the same in each currency.",
		},
	],

	cta: {
		title: "Record your team's next tutorial with Cap",
		description:
			"Record in Studio Mode, cut mistakes from the transcript, add zooms and captions, then share a link your team can comment on.",
		buttonText: "Download Cap",
		buttonLink: "/download",
		subtitle: "Free plan • macOS, Windows and Linux • Open source",
	},

	relatedLinks: [
		{
			text: "Cap for employee onboarding",
			url: "/solutions/employee-onboarding-platform",
		},
		{
			text: "how to screen record on a Mac",
			url: "/blog/how-to-screen-record-on-mac",
		},
		{
			text: "Cap for Windows",
			url: "/screen-recorder-windows",
		},
	],
};
