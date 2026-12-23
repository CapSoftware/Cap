export const howToRecordAVideoOnPcContent = {
	slug: "how-to-record-a-video-on-pc",
	title: "How to record a video on PC",
	description:
		"Open the Camera app to record yourself, or on Windows 11 press Windows logo key + Shift + R to record your screen with Snipping Tool. To record your screen, camera and voice in one video and share it as a link, use Cap.",
	seoTitle: "How to record a video on a Windows PC | Cap",
	seoDescription:
		"Record a video on your Windows PC with the Camera app, or on Windows 11 with Snipping Tool, or record your screen, webcam, microphone and system audio together in Cap, then export an MP4 or share a link.",
	publishedAt: "2026-12-22",
	category: "Tutorials",
	author: "Cap Team",
	tags: ["Video Recording", "Windows", "Webcam", "Tutorials"],
	gradientColors: ["#dbeafe", "#bfdbfe", "#93c5fd"],

	heroTLDR:
		"To record a video of yourself on a Windows PC with a built-in or connected webcam, open the Camera app, make sure Video is selected, then select Take video to start and Stop taking video to finish. To record your screen on Windows 11, press Windows logo key + Shift + R to open Snipping Tool, select an area, then select Start. To record your screen, your camera, your voice and the sound your PC plays in one video, then export an MP4 or share a link the moment you stop, use Cap. It is free for personal use and runs on 64-bit Windows 10 version 1903 or later, including Windows 11.",

	methods: [
		{
			title: "Record a video with Microsoft's Camera app and Snipping Tool",
			description:
				"Microsoft's Camera app records you through a built-in or connected webcam, and on Windows 11 Snipping Tool records an area of your screen.",
			steps: [
				{
					title: "Record yourself with the Camera app",
					content: `
            <p>The Camera app works with a camera built into your PC or a webcam you connect.</p>
            <ol>
              <li>Select <strong>Start</strong>, type <strong>Camera</strong> and select it from the search results.</li>
              <li>Make sure the <strong>Video</strong> button is selected on the right-hand side of the app. The button changes to <strong>Take video</strong>.</li>
              <li>Select <strong>Take video</strong> to start recording. The button turns into a red <strong>Stop</strong> button.</li>
              <li>Select <strong>Stop taking video</strong> to stop.</li>
            </ol>
            <p>A thumbnail of the video appears in the lower-right corner. Select it to watch the video. To find the file, select the three dots at the top right, then <strong>Open Folder</strong>.</p>
            <p>These steps follow <a href="https://support.microsoft.com/en-us/windows/hardware/camera/how-to-use-the-windows-camera-app">Microsoft's guide to the Camera app</a>.</p>
          `,
				},
				{
					title: "Record your screen with Snipping Tool on Windows 11",
					content: `
            <ol>
              <li>Press <strong>Windows logo key + Shift + R</strong>. Or open Snipping Tool, select <strong>Record</strong>, then <strong>New</strong>.</li>
              <li>Select the area of your screen you want to record.</li>
              <li>To record your voice, turn on the microphone.</li>
              <li>Select <strong>Start</strong>. When you are done, select <strong>Stop</strong>.</li>
            </ol>
            <p>These steps follow <a href="https://support.microsoft.com/en-us/windows/apps/use-snipping-tool-to-capture-screenshots">Microsoft's Snipping Tool guide</a>. For the other shortcuts built into Windows, read our <a href="/blog/how-to-screen-record-on-windows">guide to screen recording on Windows</a>.</p>
          `,
				},
			],
		},
		{
			title: "Record your screen, camera and voice with Cap",
			description:
				"Cap is an open source screen recorder with instant share links. It records a whole display, a single window or an area of your screen, together with your webcam, your microphone and the sound your PC plays, so a tutorial, a demo or a video message comes out as one finished video.",
			steps: [
				{
					title: "Step 1: Install Cap",
					content: `
            <p>Download Cap from <a href="/download">cap.so/download</a>. Cap Desktop runs on 64-bit Windows 10 version 1903 or later, including Windows 11. It also runs on 64-bit x86 Linux, packaged as a .deb, an .rpm, an AppImage and an Arch Linux package.</p>
            <p>Cap has a free plan for personal use with no credit card required.</p>
          `,
				},
				{
					title: "Step 2: Choose Studio or Instant",
					content: `
            <ul>
              <li><strong>Studio</strong> records to your PC for editing, and works locally without a Cap account. Pick it when you want to cut mistakes, add captions or export an MP4. The free plan includes Studio Mode with the full editor and 4K export at 60 fps.</li>
              <li><strong>Instant</strong> uploads while you record, so the share link is ready the moment you stop. Sign in to a Cap account before recording in Instant Mode. Pick it when the video is going straight to someone else. The free plan includes 25 shareable links a month, each up to 5 minutes long, and Cap Pro has no limit on the number or length of links.</li>
            </ul>
          `,
				},
				{
					title: "Step 3: Pick your screen, camera and audio",
					content: `
            <ol>
              <li>Under <strong>Choose a capture source</strong>, click <strong>Display</strong> to record a whole screen, <strong>Window</strong> to record one app, or <strong>Area</strong> to record a part of the screen you select.</li>
              <li>Click the camera, which reads <strong>No camera</strong> until you pick one, and choose your webcam. Cap can blur your camera background.</li>
              <li>Click the microphone, which reads <strong>No microphone</strong> until you pick one, and choose the microphone you want to talk into.</li>
              <li>Turn on the <strong>System audio</strong> switch to include the sound your PC plays, such as a video, a game or an app. Cap can record system audio together with your microphone, or on its own.</li>
            </ol>
          `,
				},
				{
					title: "Step 4: Set the frame rate and resolution",
					content: `
            <p>Open Cap's settings and go to <strong>Recording quality</strong>.</p>
            <ul>
              <li>Under <strong>Studio mode</strong>, the <strong>Frame rate</strong> setting starts at <strong>60 FPS (recommended)</strong>. On Windows, Studio Mode can capture at up to 120 fps, and it never records faster than your display refreshes.</li>
              <li>With the camera on, Studio recordings are captured at up to 30 fps.</li>
              <li>Under <strong>Instant mode</strong>, <strong>Maximum resolution</strong> sets how sharp your share link is. Instant Mode records at up to 720p on the free plan and up to 4K on Cap Pro.</li>
            </ul>
          `,
				},
				{
					title: "Step 5: Record",
					content: `
            <p>Click <strong>Start recording</strong>. When you are finished, click <strong>Stop recording</strong>.</p>
            <p>Cap records in fragments that can be recovered after a crash or power loss, and this is on by default, so a long take on a laptop that runs out of battery can still be recovered.</p>
          `,
				},
				{
					title: "Step 6: Edit, export or share",
					content: `
            <p>By default, stopping a Studio recording opens the editor (stopping an Instant recording opens its share link). In the Studio editor:</p>
            <ul>
              <li>Use scenes to switch the layout between your screen and camera, including camera only, split screen and hidden camera. Camera only turns the same recording into a video of just you.</li>
              <li>Edit the video by editing its transcript, remove filler words and shorten pauses, or split, delete and speed up clips.</li>
              <li>Add captions, which are generated on your own computer after a one-time model download.</li>
              <li>Add zooms that follow your cursor, and a background with padding, rounded corners and shadows.</li>
            </ul>
            <p>Then click <strong>Export</strong>, choose <strong>File</strong>, <strong>Clipboard</strong> or <strong>Shareable link</strong> under <strong>Destination</strong>, and click <strong>Export to file</strong> (then pick a folder and confirm <strong>Save</strong>), <strong>Export to clipboard</strong> or <strong>Create shareable link</strong>. Sharing from Studio requires a Cap account: if you are signed out, the button reads <strong>Sign in to share</strong> first. If the recording already has a link, the export panel shows that URL to copy, and choosing <strong>Reupload</strong> lets you replace the video at that link with <strong>Reupload to same link</strong> once signed in.</p>
            <ul>
              <li>Files export as MP4 at up to 4K and 60 frames per second. You can also export a GIF.</li>
              <li>Studio recordings can be exported as separate screen, camera, microphone and system audio files for use in other video editors.</li>
              <li>A shareable link can be public or private to signed-in viewers with access, and on Cap Pro it can also be password protected. Viewers can leave timestamped comments and reactions.</li>
            </ul>
          `,
				},
			],
		},
	],

	faqs: [
		{
			question: "How do I record a video on my PC?",
			answer:
				"To record yourself, open the Camera app, make sure Video is selected, then select Take video and Stop taking video. To record your screen on Windows 11, press Windows logo key + Shift + R to open Snipping Tool. To record your screen, camera, microphone and system audio in one video, use <a href='/download'>Cap</a>, choose Studio (no account needed) or sign in for Instant, pick a display, window or area, and click Start recording.",
		},
		{
			question: "Does Windows have a built-in video recorder?",
			answer:
				"On Windows 11, Snipping Tool records an area of your screen, with your microphone if you turn it on. For recording yourself through a built-in or connected webcam, you can use Microsoft's Camera app.",
		},
		{
			question:
				"How do I record myself and my screen at the same time on a PC?",
			answer:
				"In Cap, pick a display, window or area, choose your webcam and microphone, and click Start recording. In Studio Mode, scenes in the editor switch the layout between your screen and camera, including camera only, split screen and hidden camera.",
		},
		{
			question: "How do I record a video on PC with sound?",
			answer:
				"In Cap, choose a microphone for your voice and turn on the System audio switch for the sound your PC plays. Cap can record both together or system audio on its own. In Snipping Tool on Windows 11, turn on the microphone before you select Start.",
		},
		{
			question: "What frame rate should I record at?",
			answer:
				"60 fps is the recommended setting in Cap. On Windows, Studio Mode can capture at up to 120 fps, and it never records faster than your display refreshes. With the camera on, Studio recordings are captured at up to 30 fps. Exports are MP4 at up to 4K and 60 fps.",
		},
		{
			question: "How do I send a PC video as a link instead of a file?",
			answer:
				"Sign in to a Cap account and record in Instant Mode, which uploads while you record, so the share link is ready the moment you stop. From a new Studio recording, click Export, choose Shareable link under Destination, then click Create shareable link (or Sign in to share first if you are signed out; if the recording already has a link, copy the existing URL from the export panel or choose Reupload and Reupload to same link once signed in to update it). Each link can be public or private to signed-in viewers with access, and on Cap Pro it can also be password protected.",
		},
		{
			question: "Is Cap free on PC?",
			answer:
				"Cap has a free plan for personal use with no credit card required, and it includes Studio Mode with the full editor and 4K export at 60 fps. Commercial use of the official builds needs a Desktop License or Cap Pro, both listed on the <a href='/pricing'>pricing page</a>.",
		},
	],

	cta: {
		title: "Record a video on your PC with Cap",
		description:
			"Record your screen, camera and voice together, then export an MP4 or share a link the moment you stop.",
		buttonText: "Download Cap",
		buttonLink: "/download",
		subtitle:
			"Free for personal use • 64-bit Windows 10 version 1903 or later, including Windows 11",
	},

	relatedLinks: [
		{
			text: "how to screen record on Windows",
			url: "/blog/how-to-screen-record-on-windows",
		},
		{
			text: "how to screen record on any device",
			url: "/how-to-screen-record",
		},
		{
			text: "Cap for Windows",
			url: "/screen-recorder-windows",
		},
	],
};
