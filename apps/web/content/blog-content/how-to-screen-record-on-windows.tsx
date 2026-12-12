export const howToScreenRecordOnWindowsContent = {
	slug: "how-to-screen-record-on-windows",
	title: "How to screen record on Windows",
	description:
		"Press Windows logo key + Shift + R on Windows 11, or Windows logo key + Alt + R with Xbox Game Bar. Here is how the built-in tools work, and how to record with Cap and share a link.",
	seoTitle: "How to screen record on Windows 10 and 11 | Cap",
	seoDescription:
		"The built-in ways to screen record on Windows 11 and Windows 10, plus how to record a display, window or area in Cap and share a link.",
	publishedAt: "2026-12-12",
	category: "Tutorials",
	author: "Cap Team",
	tags: ["Screen Recording", "Windows", "Tutorials"],
	gradientColors: ["#dbeafe", "#bfdbfe", "#93c5fd"],

	heroTLDR:
		"To screen record on Windows 11, press Windows logo key + Shift + R to open the Snipping Tool recorder, select the area of the screen you want to record, and select Start. On Windows 10 or 11 you can also press Windows logo key + Alt + R to record the game or app you are in with Xbox Game Bar. To record a whole display, a single window or an area of the screen you select, then edit it or share a link the moment you stop, use Cap. It is free for personal use and runs on 64-bit Windows 10 version 1903 or later, including Windows 11.",

	methods: [
		{
			title: "Screen record with the tools built into Windows",
			description:
				"On Windows 11, Snipping Tool records a part of the screen you select. On Windows 10 and 11, Xbox Game Bar records the game or app you are using.",
			steps: [
				{
					title: "Use Snipping Tool on Windows 11",
					content: `
            <ol>
              <li>Press <strong>Windows logo key + Shift + R</strong>. Or open Snipping Tool, select <strong>Record</strong>, then <strong>New</strong>.</li>
              <li>Select the area of the screen you want to record.</li>
              <li>Turn on the microphone if you want your voice in the recording.</li>
              <li>Select <strong>Start</strong>. When you are finished, select <strong>Stop</strong>.</li>
            </ol>
            <p>The recording saves to your Screen Recordings folder. Snipping Tool can also turn it into a GIF of up to 30 seconds.</p>
            <p>These steps follow <a href="https://support.microsoft.com/en-us/windows/apps/use-snipping-tool-to-capture-screenshots">Microsoft's Snipping Tool guide</a>.</p>
          `,
				},
				{
					title: "Use Xbox Game Bar on Windows 10 and 11",
					content: `
            <p>First make sure Xbox Game Bar is on: open Settings, search for xbox and turn on <strong>Enable Xbox Game Bar</strong>.</p>
            <ol>
              <li>Open the game or app you want to record.</li>
              <li>Press <strong>Windows logo key + Alt + R</strong> to start recording. Press it again to stop.</li>
              <li>Press <strong>Windows logo key + Alt + M</strong> to turn the microphone on or off while you record. <strong>Windows logo key + G</strong> shows the Game Bar controls.</li>
            </ol>
            <p>Recordings save as MP4 files in the Captures folder inside Videos, named after the game or app with the date and time.</p>
            <p>These steps follow <a href="https://support.microsoft.com/en-us/accessibility/windows/use-a-screen-reader-to-record-your-screen-with-xbox-game-bar">Microsoft's Game Bar guide</a>.</p>
          `,
				},
			],
		},
		{
			title: "Screen record on Windows with Cap",
			description:
				"Cap is an open source screen recorder with instant share links. It records a whole display, a single window or an area of the screen you select.",
			steps: [
				{
					title: "Step 1: Install Cap",
					content:
						'Download Cap from <a href="/download">cap.so/download</a>. It runs on 64-bit Windows 10 version 1903 or later, including Windows 11, and it is free for personal use with no credit card.',
				},
				{
					title: "Step 2: Choose Instant or Studio",
					content: `
            <ul>
              <li><strong>Instant</strong> uploads while you record, so the share link is ready the moment you stop. It records at up to 720p on the free plan and up to 4K on Cap Pro.</li>
              <li><strong>Studio</strong> records to your PC and opens the editor when you stop. Use it when you want to cut mistakes, add zooms that follow your cursor, or add captions that are generated on your own computer.</li>
            </ul>
            <p>The third mode, Screenshot, captures stills you can annotate with arrows, shapes, text and blur.</p>
          `,
				},
				{
					title: "Step 3: Pick what to record",
					content: `
            <p>Choose a whole display, a single window or an area of the screen you select, then start recording.</p>
            <ul>
              <li>Cap can blur your camera background or remove it entirely. In the Studio editor, scenes switch the layout between your screen and camera, including camera only, split screen and hidden camera.</li>
              <li>The teleprompter window stays hidden from your recording.</li>
              <li>Cap records in fragments that can be recovered if your PC crashes or loses power, and this is on by default.</li>
            </ul>
          `,
				},
				{
					title: "Step 4: Share a link or export a file",
					content: `
            <p>In Instant Mode, copy your share link and send it. In Studio Mode, the editor opens, and you can export to a file, copy to the clipboard, or create a shareable link.</p>
            <ul>
              <li>Cap exports MP4 video at up to 4K resolution and 60 frames per second. The free plan includes 4K export at 60 fps.</li>
              <li>You can also export a GIF, or a transparent MOV for compositing in another editor.</li>
              <li>Each shared link can be public, private to signed-in viewers with access, or password protected, and viewers can leave timestamped comments and reactions.</li>
            </ul>
          `,
				},
			],
		},
	],

	faqs: [
		{
			question: "How do I screen record on Windows 11?",
			answer:
				"Press Windows logo key + Shift + R to open the Snipping Tool recorder, select the area of the screen you want to record, then select Start and Stop. To record a whole display, a single window or an area and share a link the moment you stop, use Cap's Instant Mode.",
		},
		{
			question: "How do I screen record on Windows 10?",
			answer:
				"Xbox Game Bar works on Windows 10. Open the app you want to record and press Windows logo key + Alt + R to start and stop. Cap also runs on 64-bit Windows 10 version 1903 or later, and records a display, a window or an area you select.",
		},
		{
			question: "How do I screen record on a PC or laptop?",
			answer:
				"Cap runs on 64-bit Windows 10 version 1903 or later, including Windows 11, on a desktop PC or a laptop. Download Cap from <a href='/download'>cap.so/download</a>, choose Instant or Studio, pick a display, a window or an area, and record. Cap records in fragments, so a recording can be recovered if your laptop loses power.",
		},
		{
			question: "What is the keyboard shortcut to screen record on Windows?",
			answer:
				"On Windows 11, Windows logo key + Shift + R starts a Snipping Tool recording. On Windows 10 and 11, Windows logo key + Alt + R starts and stops an Xbox Game Bar recording, and Windows logo key + Alt + M turns the microphone on or off.",
		},
		{
			question: "Where do screen recordings save on Windows?",
			answer:
				"Snipping Tool saves to your Screen Recordings folder. Xbox Game Bar saves MP4 files to the Captures folder inside Videos. In Cap, Studio Mode records to your PC and opens the editor when you stop, and Instant Mode uploads while you record.",
		},
		{
			question: "How do I share a Windows screen recording as a link?",
			answer:
				"Record in Cap's Instant Mode, which uploads while you record. When you stop, your share link is ready to copy. The free plan includes 25 shareable links a month of up to 5 minutes each, and Cap Pro has no limit on the number or length of links.",
		},
		{
			question: "Is Cap free on Windows?",
			answer:
				"Cap has a free plan for personal use with no credit card required. It includes Studio Mode with the full editor and 4K export at 60 fps. Commercial use of the official builds needs a Desktop License or Cap Pro, both listed on the <a href='/pricing'>pricing page</a>.",
		},
	],

	cta: {
		title: "Record your Windows screen with Cap",
		description:
			"Record a display, a window or an area, then share a link the moment you stop or export an MP4.",
		buttonText: "Download Cap",
		buttonLink: "/download",
		subtitle:
			"Free for personal use • 64-bit Windows 10 version 1903 or later, including Windows 11",
	},

	relatedLinks: [
		{
			text: "how to screen record on any device",
			url: "/how-to-screen-record",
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
