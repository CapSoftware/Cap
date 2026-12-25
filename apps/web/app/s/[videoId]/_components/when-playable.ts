const LONGEST_WAIT_MS = 4000;

let playable: Promise<void> | undefined;

/**
 * Resolves once the video has a frame to show, the viewer touches the page, or
 * a few seconds pass. Code the first play does not need waits for it, so on a
 * slow line it does not share the connection with the video and the player.
 */
export function whenPlayable(): Promise<void> {
	playable ??= new Promise((resolve) => {
		const events = ["loadeddata", "pointerdown", "keydown"];
		const done = () => {
			clearTimeout(timer);
			for (const event of events)
				document.removeEventListener(event, done, true);
			resolve();
		};
		const timer = setTimeout(done, LONGEST_WAIT_MS);
		for (const event of events) document.addEventListener(event, done, true);
		for (const video of document.querySelectorAll("video"))
			if (video.readyState >= HTMLMediaElement.HAVE_CURRENT_DATA) done();
	});
	return playable;
}
