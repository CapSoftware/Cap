export const howToScreenRecordOnMacContent = {
	slug: "how-to-screen-record-on-mac",
	title: "How to screen record on a Mac",
	description:
		"Open the Screenshot app by pressing Shift, Command and 5, then click the Record button. Here are Apple's built-in steps, and how to record with your voice, your camera and a share link in Cap.",
	seoTitle: "How to screen record on a Mac, with audio | Cap",
	seoDescription:
		"Apple's built-in steps for screen recording on a Mac, plus how to record with your voice and camera in Cap and share a link.",
	publishedAt: "2026-12-02",
	category: "Tutorials",
	author: "Cap Team",
	tags: ["Screen Recording", "Mac", "Tutorials"],
	gradientColors: ["#fed7aa", "#fdba74", "#fb923c"],

	heroTLDR:
		"To screen record on a Mac, open the Screenshot app by pressing Shift, Command and 5. Choose Record Entire Screen or Record Selected Portion, then click the Record button in the Screenshot toolbar. To stop recording, click the Stop button in the menu bar, or press Command-Control-Esc. By default, recordings are saved to your desktop. To also record your microphone, your camera and, on macOS 13 or later, the sound your Mac plays, then edit or share a link, use Cap. It is free for personal use and runs natively on Apple silicon and Intel Macs.",

	methods: [
		{
			title: "Screen record with the built-in Screenshot app",
			description:
				"You can use Screenshot or QuickTime Player to make a video recording of the entire screen or just a selected portion of it. These steps follow Apple's own guide.",
			steps: [
				{
					title: "Use the Screenshot app",
					content: `
            <ol>
              <li>Open the Screenshot app by pressing these three keys together: <strong>Shift</strong>, <strong>Command</strong> and <strong>5</strong>. You should see an onscreen toolbar.</li>
              <li>Choose <strong>Record Entire Screen</strong>, <strong>Record Selected Window</strong> (available in macOS Tahoe 26 or later) or <strong>Record Selected Portion</strong>. You can adjust the selected portion by dragging its borders with your mouse or trackpad.</li>
              <li>Before starting your recording, you can click <strong>Options</strong> in the toolbar to change the recording settings. To record your voice or other audio with the screen recording, choose a microphone. To record system audio with the screen recording in macOS 27 Golden Gate or later, choose <strong>Include System Audio</strong>.</li>
              <li>To start recording, click the <strong>Record</strong> button in the Screenshot toolbar. Or if recording a selected window, click the window that you want to record.</li>
              <li>To stop recording, click the Stop button in the menu bar, or press <strong>Command-Control-Esc</strong> (Escape).</li>
            </ol>
            <p>When you see a thumbnail of the recording in the corner of your screen, click it to edit the recording. Or wait for the recording to save to your desktop.</p>
          `,
				},
				{
					title: "Or use QuickTime Player",
					content: `
            <ol>
              <li>Open QuickTime Player from your Applications folder. From the File menu in the menu bar, choose <strong>New Screen Recording</strong>. Or press <strong>Control-Command-N</strong>.</li>
              <li>If you see the onscreen controls described above, follow the steps for the Screenshot app. If you see the Screen Recording window, you can click the arrow next to the Record button to choose a microphone.</li>
              <li>To start recording, click the Record button, then click anywhere on the screen to begin recording the entire screen. Or drag to select an area to record, then click <strong>Start Recording</strong> within that area.</li>
              <li>To stop recording, click the Stop button in the menu bar, or press Command-Control-Esc (Escape). After you stop recording, QuickTime Player automatically opens the recording.</li>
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
              <li>Files export as MP4 at 480p, 720p, 1080p or 4K, at 15, 30 or 60 frames per second. The free plan includes 4K export at 60 fps.</li>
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
				"Yes. You can use Screenshot or QuickTime Player to make a video recording of the entire screen or just a selected portion of it. Cap adds instant share links, a full editor, and separate microphone and system audio files from Studio recordings.",
		},
		{
			question: "How do I screen record on a Mac with audio?",
			answer:
				"In the Screenshot app, click Options and choose a microphone to record your voice or other audio. To record system audio with the screen recording in macOS 27 Golden Gate or later, choose Include System Audio. In Cap, choose your microphone, and on macOS 13 or later switch No System Audio to Record System Audio. For more detail, read our <a href='/blog/record-screen-mac-system-audio'>guide to recording a Mac screen with audio</a>.",
		},
		{
			question: "How do I screen record on a MacBook?",
			answer:
				"Open Cap and click Start Recording. Cap has native builds for Apple silicon and Intel Macs and runs on macOS 12.3 or later.",
		},
		{
			question: "How do I stop a screen recording on a Mac?",
			answer:
				"In the Screenshot app or QuickTime Player, click the Stop button in the menu bar, or press Command-Control-Esc (Escape). In Cap, click Stop Recording.",
		},
		{
			question: "Where do screen recordings save on a Mac?",
			answer:
				"By default, recordings from the Screenshot app are saved to your desktop. In Cap, Studio Mode records to your Mac and opens the editor when you stop, and Instant Mode uploads while you record.",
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
