const STRAY = new Set("])}>.,;:!?'\"");

// Same rule as trimStray in src/shared.ts: a message app can glue closing
// punctuation onto a pasted link, which the fragment never lets the server fix.
function trimStray(value) {
	let end = value.length;
	for (;;) {
		if (end > 0 && STRAY.has(value[end - 1])) {
			end -= 1;
			continue;
		}
		const encoded = /%([0-9a-fA-F]{2})$/.exec(value.slice(0, end));
		if (encoded && STRAY.has(String.fromCharCode(Number(`0x${encoded[1]}`)))) {
			end -= 3;
			continue;
		}
		return value.slice(0, end);
	}
}

// The page runs sandboxed and never sees the read key, only this derived
// answer credential; the server holds its SHA-256 (answerToken in src/answers.ts).
async function answerToken(readToken) {
	const digest = await crypto.subtle.digest(
		"SHA-256",
		new TextEncoder().encode(`share-answer/1:${readToken}`),
	);
	return Array.from(new Uint8Array(digest), (byte) =>
		byte.toString(16).padStart(2, "0"),
	).join("");
}

// The page stays inside this viewer so the address bar keeps /s/ID#KEY, which
// reopens after a reload or from another app; the page's own URL needs the
// session cookie and a SameSite=Strict cookie is not sent from other apps.
function showPage(src, title) {
	const frame = document.createElement("iframe");
	frame.className = "page";
	frame.title = title;
	frame.setAttribute("sandbox", "allow-scripts allow-forms");
	frame.src = src;
	document.title = title;
	document.body.className = "page-view";
	document.body.replaceChildren(frame);
	offerVoice(frame);
}

const VOICE_LIMIT_MS = 120_000;

const clock = (ms) => {
	const seconds = Math.floor(ms / 1000);
	return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
};

function button(text, className) {
	const element = document.createElement("button");
	element.type = "button";
	element.className = className;
	element.textContent = text;
	return element;
}

// Browsers refuse the microphone to a sandboxed page's opaque origin, so this
// viewer records on the page's behalf behind its own panel, which the page
// cannot draw over or press. The page only asks; the person starts, stops and
// then chooses to use the clip before the viewer hands it to the page.
function recordVoice(label) {
	return new Promise((resolve, reject) => {
		const panel = document.createElement("div");
		panel.className = "voice-panel";
		panel.setAttribute("role", "dialog");
		panel.setAttribute("aria-label", "Voice note");
		const text = document.createElement("p");
		text.textContent = label
			? `Record a voice note about: ${label}`
			: "Record a voice note";
		const note = document.createElement("p");
		note.className = "voice-note";
		note.textContent =
			"Up to 2 minutes. You choose whether to use it after you stop.";
		const start = button("Start recording", "voice-primary");
		const cancel = button("Cancel", "voice-secondary");
		const actions = document.createElement("div");
		actions.className = "voice-actions";
		actions.append(start, cancel);
		panel.append(text, note, actions);
		document.body.append(panel);
		let recorder;
		let timer;
		let stopping = false;
		let settled = false;
		const finish = (error, result) => {
			if (settled) return;
			settled = true;
			clearInterval(timer);
			recorder?.cancel();
			panel.remove();
			if (error) reject(error);
			else resolve(result);
		};
		cancel.addEventListener("click", () => finish(new Error("cancelled")));
		const review = (memo) => {
			clearInterval(timer);
			if (settled) return;
			const result = {
				blob: memo.blob,
				contentType: memo.mimeType,
				durationMs: memo.durationMs,
			};
			text.textContent = `Voice note recorded (${clock(result.durationMs)})`;
			note.textContent = "Use it for your comment, or discard it.";
			const use = button("Use this recording", "voice-primary");
			const discard = button("Discard", "voice-secondary");
			use.addEventListener("click", () => finish(null, result));
			discard.addEventListener("click", () => finish(new Error("cancelled")));
			actions.replaceChildren(use, discard);
		};
		const stopRecording = () => {
			if (stopping || settled) return;
			stopping = true;
			recorder
				.stop()
				.then(review, (error) =>
					finish(
						new Error(
							error?.message === "Nothing was recorded."
								? "nothing was recorded"
								: "recording failed",
						),
					),
				);
		};
		start.addEventListener("click", async () => {
			start.disabled = true;
			recorder = new ShareVoice.VoiceRecorder(() => {
				stopRecording();
			}, VOICE_LIMIT_MS - 500);
			try {
				await recorder.start();
			} catch (error) {
				finish(
					new Error(
						error?.message === "Recording failed."
							? "recording failed"
							: "microphone unavailable",
					),
				);
				return;
			}
			if (settled) {
				recorder.cancel();
				return;
			}
			text.textContent = "Recording…";
			note.textContent = `0:00 of ${clock(VOICE_LIMIT_MS)}`;
			const stop = button("Stop", "voice-primary");
			actions.replaceChildren(stop, cancel);
			stop.addEventListener("click", stopRecording);
			timer = setInterval(() => {
				note.textContent = `${clock(recorder.elapsedMs)} of ${clock(VOICE_LIMIT_MS)}`;
			}, 250);
		});
	});
}

const VOICE_COOLDOWN_MS = 1500;

// Only the page the viewer loaded may ask: the sandbox lets the frame navigate
// itself, and any later document in it is no longer the shared page.
function offerVoice(frame) {
	const supported =
		typeof ShareVoice !== "undefined" && ShareVoice.voiceSupported();
	const send = (message) => frame.contentWindow?.postMessage(message, "*");
	let loads = 0;
	frame.addEventListener("load", () => {
		loads += 1;
		send({ type: "share:voice", available: supported && loads === 1 });
	});
	let busy = false;
	let closedAt = 0;
	window.addEventListener("message", (event) => {
		if (event.source !== frame.contentWindow) return;
		const { type, anchor, label } = event.data ?? {};
		if (type !== "share:record") return;
		const tag = typeof anchor === "string" ? anchor.slice(0, 80) : "";
		const refusal = !supported
			? "unsupported"
			: loads !== 1
				? "unavailable"
				: busy || Date.now() - closedAt < VOICE_COOLDOWN_MS
					? "busy"
					: "";
		if (refusal) {
			send({ type: "share:record-failed", anchor: tag, reason: refusal });
			return;
		}
		busy = true;
		recordVoice(typeof label === "string" ? label.slice(0, 120) : "")
			.then((result) => {
				if (loads === 1)
					send({ type: "share:recorded", anchor: tag, ...result });
			})
			.catch((error) =>
				send({
					type:
						error.message === "cancelled"
							? "share:record-cancelled"
							: "share:record-failed",
					anchor: tag,
					reason: error.message,
				}),
			)
			.finally(() => {
				busy = false;
				closedAt = Date.now();
			});
	});
}

async function openShare() {
	const path = trimStray(location.pathname);
	const space = !path.startsWith("/s/");
	const id = path.split("/").at(-1);
	const base = space ? `/api/v1/spaces/${id}` : `/api/v1/shares/${id}`;
	const token = trimStray(location.hash.slice(1));
	if (token) {
		const access = await fetch(`${base}/access`, {
			method: "POST",
			headers: { Authorization: `Bearer ${token}` },
			credentials: "same-origin",
		});
		if (!access.ok)
			throw new Error("This link has expired, was revoked, or is incomplete.");
	}
	const response = await fetch(`${base}/metadata`, {
		credentials: "same-origin",
	});
	if (!response.ok)
		throw new Error(
			"Open the full link you were sent to view this. It may have expired or been revoked.",
		);
	const share = await response.json();
	if (share.contentType === "text/html") {
		const answer =
			token && (share.questions || share.comments)
				? `#answer=${await answerToken(token)}`
				: "";
		showPage(`${base}/page${answer}`, share.title);
		return;
	}
	document.title = document.title.replace("Shared recording", share.title);
	document.getElementById("title").textContent = share.title;
	document.getElementById("status").textContent =
		`Available until ${new Date(share.expiresAt).toLocaleString()}`;
	const element = document.getElementById(
		share.contentType === "video/mp4" ? "video" : "image",
	);
	element.src = `${base}/media`;
	if (share.captions && share.contentType === "video/mp4") {
		const track = document.createElement("track");
		Object.assign(track, {
			kind: "captions",
			label: "English",
			srclang: "en",
			src: `${base}/captions`,
			default: true,
		});
		element.append(track);
	}
	element.hidden = false;
}
openShare().catch((error) => {
	document.getElementById("title").textContent = "Link unavailable";
	document.getElementById("status").textContent = error.message;
});
