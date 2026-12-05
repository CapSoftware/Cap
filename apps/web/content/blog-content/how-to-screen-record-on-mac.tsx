export const howToScreenRecordOnMacContent = {
	slug: "how-to-screen-record-on-mac",
	title: "How to screen record on a Mac",
	description:
		"Press Shift-Command-5 and click Record. Here is how the built-in Mac tools work, and how to record your voice, your camera and a share link with Cap.",
	seoTitle: "How to screen record on a Mac | Cap",
	seoDescription:
		"Apple's built-in steps for screen recording on a Mac, plus how to record with your voice and camera in Cap and share a link.",
	publishedAt: "2026-12-02",
	category: "Tutorials",
	author: "Cap Team",
	tags: ["Screen Recording", "Mac", "Tutorials"],
	gradientColors: ["#fed7aa", "#fdba74", "#fb923c"],

	heroTLDR:
		"To screen record on a Mac, press Shift-Command-5 to open the Screenshot toolbar, pick the whole screen or a selected part, and click Record. Stop it from the menu bar or with Command-Control-Esc, and the file saves to your desktop. To also record your microphone, your camera and, on macOS 13 or later, the sound your Mac plays, then edit or share a link, use Cap. It is free for personal use and runs natively on Apple silicon and Intel Macs.",

	methods: [
		{
			title: "Screen record with the built-in Screenshot app",
			description:
				"macOS has two built-in recorders, the Screenshot app and QuickTime Player. Both capture the whole screen or a part of it.",
			steps: [
				{
					title: "Use the Screenshot app",
					content: `
            <ol>
              <li>Press <strong>Shift-Command-5</strong> to open the Screenshot toolbar.</li>
              <li>Pick what to capture: <strong>Record Entire Screen</strong>, <strong>Record Selected Portion</strong> (drag the edges of the box to resize it), or <strong>Record Selected Window</strong> on macOS Tahoe 26 or later.</li>
              <li>Open <strong>Options</strong> to set things up first. Pick a microphone if you want your voice in the recording. On macOS 27 Golden Gate or later, turn on <strong>Include System Audio</strong> to capture the sound your Mac plays. Options also has a countdown timer, Show Mouse Clicks and the folder the file saves to.</li>
              <li>Click <strong>Record</strong>. If you chose a window, click that window to start.</li>
              <li>When you are finished, click the Stop button in the menu bar or press <strong>Command-Control-Esc</strong>.</li>
            </ol>
            <p>A thumbnail appears in the corner of the screen. Click it to edit the recording, or leave it and the file lands on your desktop.</p>
            <p>These steps follow <a href="https://support.apple.com/en-us/102618">Apple's support guide</a>.</p>
          `,
				},
				{
					title: "Or use QuickTime Player",
					content: `
            <ol>
              <li>Open QuickTime Player, then choose <strong>File &gt; New Screen Recording</strong> or press <strong>Control-Command-N</strong>. If the Screenshot toolbar opens, use the steps above.</li>
              <li>If the Screen Recording window opens instead, click the arrow next to Record to pick a microphone.</li>
              <li>Click Record, then click anywhere to capture the whole screen, or drag out an area and click <strong>Start Recording</strong>.</li>
              <li>Stop from the menu bar or with Command-Control-Esc. QuickTime Player opens the recording straight away.</li>
            </ol>
          `,
				},
			],
		},
		{
			title: "Screen record on a Mac with Cap",
			description:
				"Cap is an open source screen recorder with instant share links. It records your screen, your microphone, your camera and, on macOS 13 or later, the sound your Mac plays.",
			steps: [
				{
					title: "Step 1: Install Cap",
					content:
						'Download Cap from <a href="/download">cap.so/download</a>. It runs on macOS 12.3 or later, with native builds for Apple silicon and Intel Macs, and it is free for personal use with no credit card.',
				},
				{
					title: "Step 2: Choose Instant or Studio",
					content: `
            <ul>
              <li><strong>Instant</strong> uploads while you record, so the share link is ready the moment you stop. It records at up to 720p on the free plan and up to 4K on Cap Pro.</li>
              <li><strong>Studio</strong> records to your Mac and opens the editor when you stop. Use it when you want to cut mistakes, add zooms that follow your cursor, or add captions before anyone watches.</li>
            </ul>
            <p>The third mode, Screenshot, captures stills you can annotate with arrows, shapes, text and blur.</p>
          `,
				},
				{
					title: "Step 3: Pick what to record and your audio",
					content: `
            <ol>
              <li>Under <strong>Choose a capture source</strong>, pick <strong>Display</strong>, <strong>Window</strong> or <strong>Area</strong>. For an area, click and drag to select it.</li>
              <li>Choose your microphone. On macOS 13 or later, switch <strong>No System Audio</strong> to <strong>Record System Audio</strong> to capture the sound your Mac plays alongside your voice.</li>
              <li>Pick a camera to add yourself to the recording. Cap can blur the background behind you or remove it.</li>
              <li>Click <strong>Start Recording</strong>. When you are done, click <strong>Stop Recording</strong>.</li>
            </ol>
            <p>While you record on a Mac, you can draw on screen with a pen, highlighter, arrows and rectangles. The teleprompter window stays hidden from your recording, and Cap records in fragments that can be recovered after a crash or power loss.</p>
          `,
				},
				{
					title: "Step 4: Share a link or export a file",
					content: `
            <p>In Instant Mode, copy your share link and send it. In Studio Mode, the editor opens. Open <strong>Export</strong> and choose <strong>Export to File</strong>, <strong>Export to Clipboard</strong> or <strong>Create shareable link</strong>.</p>
            <ul>
              <li>Files export as MP4 at 720p, 1080p or 4K, at 15, 30 or 60 frames per second. The free plan includes 4K export at 60 fps.</li>
              <li>You can also export a GIF, or a transparent MOV for compositing in another editor.</li>
              <li>Studio recordings can be exported as separate screen, camera, microphone and system audio files for use in other video editors.</li>
              <li>Each shared link can be public, private to signed-in viewers with access, or password protected, and viewers can leave timestamped comments and reactions.</li>
            </ul>
          `,
				},
			],
		},
	],

	faqs: [
		{
			question: "Can you screen record on a Mac?",
			answer:
				"Yes. macOS has two built-in recorders, the Screenshot app (Shift-Command-5) and QuickTime Player, and both capture the whole screen or a selected part. Cap adds instant share links, a full editor, and separate microphone and system audio files from Studio recordings.",
		},
		{
			question: "How do I screen record on a Mac with audio?",
			answer:
				"In the Screenshot app, open Options and pick a microphone. On macOS 27 Golden Gate or later you can also turn on Include System Audio there. In Cap, choose your microphone, and on macOS 13 or later switch No System Audio to Record System Audio. For more detail, read our <a href='/blog/record-screen-mac-system-audio'>guide to recording a Mac screen with audio</a>.",
		},
		{
			question: "How do I screen record on a MacBook?",
			answer:
				"Open Cap and click Start Recording. Cap has native builds for Apple silicon and Intel Macs and runs on macOS 12.3 or later.",
		},
		{
			question: "How do I stop a screen recording on a Mac?",
			answer:
				"Click the Stop button in the menu bar or press Command-Control-Esc. That works for both the Screenshot app and QuickTime Player. In Cap, click Stop Recording.",
		},
		{
			question: "Where do screen recordings save on a Mac?",
			answer:
				"The Screenshot app saves to your desktop unless you pick another folder under Options. In Cap, Studio Mode records to your Mac and opens the editor when you stop, and Instant Mode uploads while you record.",
		},
		{
			question: "How do I share a Mac screen recording as a link?",
			answer:
				"Record in Cap's Instant Mode, which uploads while you record. When you stop, your share link is ready to copy. The free plan includes 25 shareable links a month of up to 5 minutes each, and Cap Pro has no limit on the number or length of links.",
		},
		{
			question: "Is Cap free on a Mac?",
			answer:
				"Cap has a free plan for personal use with no credit card required. It includes Studio Mode with the full editor and 4K export at 60 fps. Commercial use of the official builds needs a Desktop License or Cap Pro, both listed on the <a href='/pricing'>pricing page</a>.",
		},
	],

	cta: {
		title: "Record your Mac screen with Cap",
		description:
			"Pick a display, window or area, add your voice and camera, then share a link or export an MP4.",
		buttonText: "Download Cap",
		buttonLink: "/download",
		subtitle:
			"Free for personal use • Apple silicon and Intel Macs • macOS 12.3 or later",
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
			text: "Cap for Mac",
			url: "/screen-recorder-mac",
		},
	],
};
