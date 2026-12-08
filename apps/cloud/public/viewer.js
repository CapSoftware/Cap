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
	const until = `Available until ${new Date(share.expiresAt).toLocaleString()}`;
	document.getElementById("status").textContent =
		space && share.version ? `Version ${share.version} · ${until}` : until;
	const element = document.getElementById(
		share.contentType === "video/mp4" ? "video" : "image",
	);
	// A space's film is fetched by version, so a tab left open across a
	// publish keeps playing the version it shows.
	const file = (name) =>
		space ? `${base}/${name}/${share.version}` : `${base}/${name}`;
	element.src = file("media");
	if (share.captions && share.contentType === "video/mp4") {
		const track = document.createElement("track");
		Object.assign(track, {
			kind: "captions",
			label: "English",
			srclang: "en",
			src: file("captions"),
			default: true,
		});
		element.append(track);
	}
	element.hidden = false;
	if (space && share.contentType === "video/mp4" && share.comments && token)
		filmNotes(element, base, share.version, await answerToken(token));
}

const filmClock = (seconds) => {
	const whole = Math.max(0, Math.floor(seconds));
	const hours = Math.floor(whole / 3600);
	const minutes = Math.floor((whole % 3600) / 60);
	const rest = String(whole % 60).padStart(2, "0");
	return hours
		? `${hours}:${String(minutes).padStart(2, "0")}:${rest}`
		: `${minutes}:${rest}`;
};

const FILM_ANCHOR =
	/^v:(\d{1,6}) t:(\d{1,5}\.\d{2})(?: x:(\d\.\d{3}) y:(\d\.\d{3}))?$/;

function parseFilmAnchor(anchor) {
	const found = FILM_ANCHOR.exec(anchor ?? "");
	if (!found) return { general: true };
	return {
		version: Number(found[1]),
		t: Number(found[2]),
		...(found[3] === undefined
			? {}
			: { x: Number(found[3]), y: Number(found[4]) }),
	};
}

// The picture inside the element: a video is drawn letterboxed (object-fit:
// contain), so the bars around it are not part of the frame.
function pictureBox(video) {
	const width = video.clientWidth;
	const height = video.clientHeight;
	if (!video.videoWidth || !video.videoHeight || !width || !height) return;
	const scale = Math.min(width / video.videoWidth, height / video.videoHeight);
	const w = video.videoWidth * scale;
	const h = video.videoHeight * scale;
	return { left: (width - w) / 2, top: (height - h) / 2, width: w, height: h };
}

function make(tag, className, text) {
	const made = document.createElement(tag);
	if (className) made.className = className;
	if (text !== undefined) made.textContent = text;
	return made;
}

function filmNotes(video, base, version, answer) {
	const stage = make("div", "film-stage");
	video.replaceWith(stage);
	const overlay = make("div", "film-overlay");
	overlay.hidden = true;
	const pin = make("span", "film-pin");
	pin.hidden = true;
	stage.append(video, overlay, pin);

	const strip = make("div", "film-strip");
	const playhead = make("span", "film-playhead");
	strip.append(playhead);

	const add = button("Add note", "film-primary");
	const actions = make("div", "film-actions");
	actions.append(add);

	const composer = make("form", "film-composer");
	composer.hidden = true;
	const where = make("p", "film-where");
	const hint = make("p", "film-hint");
	const wholeLabel = make("label", "film-whole");
	const whole = document.createElement("input");
	whole.type = "checkbox";
	wholeLabel.append(whole, " About the whole film, not this moment");
	const textId = "film-note-text";
	const textLabel = make("label", "film-label", "Your note");
	textLabel.htmlFor = textId;
	const text = document.createElement("textarea");
	text.id = textId;
	text.rows = 3;
	text.maxLength = 4000;
	text.required = true;
	const send = make("button", "film-primary", "Send note");
	send.type = "submit";
	const clear = button("Remove spot", "film-secondary");
	clear.hidden = true;
	const cancel = button("Cancel", "film-secondary");
	const buttons = make("div", "film-buttons");
	buttons.append(send, clear, cancel);
	const problem = make("p", "film-problem");
	problem.setAttribute("role", "status");
	composer.append(where, hint, wholeLabel, textLabel, text, buttons, problem);

	const newer = make("p", "film-newer");
	newer.setAttribute("role", "status");
	newer.hidden = true;

	const notes = make("section", "film-notes");
	const heading = make("h2", "", "Notes");
	const list = make("ol", "film-list");
	const empty = make(
		"p",
		"film-empty",
		"No notes yet. Pause anywhere and add one.",
	);
	notes.append(heading, empty, list);

	stage.after(strip, actions, composer, newer, notes);

	let noting = false;
	let at = 0;
	let spot;
	let shown;
	let listed = [];

	const placePin = () => {
		const point = noting ? spot : shown;
		const box = pictureBox(video);
		if (!point || !box) {
			pin.hidden = true;
			return;
		}
		pin.hidden = false;
		pin.classList.toggle("film-pin-shown", !noting);
		pin.style.left = `${box.left + point.x * box.width}px`;
		pin.style.top = `${box.top + point.y * box.height}px`;
	};

	const describe = () => {
		if (whole.checked) {
			where.textContent = "About the whole film";
			hint.textContent = "";
			return;
		}
		where.textContent = `At ${filmClock(at)} (version ${version})`;
		hint.textContent = spot
			? "Spot marked. Click the picture again to move it."
			: "Optional: click the picture to mark the spot you mean.";
	};

	const leave = () => {
		noting = false;
		spot = undefined;
		composer.hidden = true;
		overlay.hidden = true;
		video.controls = true;
		add.hidden = false;
		whole.checked = false;
		clear.hidden = true;
		problem.textContent = "";
		placePin();
	};

	add.addEventListener("click", () => {
		video.pause();
		noting = true;
		shown = undefined;
		at = video.currentTime || 0;
		spot = undefined;
		video.controls = false;
		overlay.hidden = false;
		composer.hidden = false;
		add.hidden = true;
		describe();
		placePin();
		text.focus({ preventScroll: true });
	});

	overlay.addEventListener("click", (event) => {
		if (!noting || whole.checked) return;
		const box = pictureBox(video);
		if (!box) return;
		const bounds = video.getBoundingClientRect();
		const x = (event.clientX - bounds.left - box.left) / box.width;
		const y = (event.clientY - bounds.top - box.top) / box.height;
		if (x < 0 || x > 1 || y < 0 || y > 1) {
			hint.textContent =
				"That is outside the picture. Click on the picture itself.";
			return;
		}
		spot = { x, y };
		clear.hidden = false;
		describe();
		placePin();
	});

	clear.addEventListener("click", () => {
		spot = undefined;
		clear.hidden = true;
		describe();
		placePin();
	});

	whole.addEventListener("change", () => {
		overlay.hidden = whole.checked;
		if (whole.checked) {
			spot = undefined;
			clear.hidden = true;
		}
		describe();
		placePin();
	});

	cancel.addEventListener("click", leave);
	document.addEventListener("keydown", (event) => {
		if (event.key === "Escape" && noting) leave();
	});

	const anchorFor = () => {
		if (whole.checked) return "general";
		const t = Math.min(Math.max(at, 0), 99999.99).toFixed(2);
		if (!spot) return `v:${version} t:${t}`;
		const part = (value) => Math.min(Math.max(value, 0), 1).toFixed(3);
		return `v:${version} t:${t} x:${part(spot.x)} y:${part(spot.y)}`;
	};

	composer.addEventListener("submit", async (event) => {
		event.preventDefault();
		if (!text.value.trim()) {
			problem.textContent = "Write your note first.";
			return;
		}
		const form = new FormData();
		form.set("anchor", anchorFor());
		form.set("text", text.value);
		send.disabled = true;
		problem.textContent = "Sending…";
		try {
			const response = await fetch(`${base}/comments`, {
				method: "POST",
				headers: { Authorization: `Bearer ${answer}` },
				body: form,
				credentials: "same-origin",
			});
			const body = await response.json().catch(() => ({}));
			if (!response.ok) throw new Error(body.error || "The note was not sent.");
			text.value = "";
			leave();
			if (body.version > version) {
				newer.textContent = `Version ${body.version} is out. Your note was kept for version ${version}. Reload to watch the new one.`;
				newer.hidden = false;
			}
			await refresh();
		} catch (error) {
			problem.textContent = error.message;
		} finally {
			send.disabled = false;
		}
	});

	const show = (note) => {
		if (noting) leave();
		if (note.general) return;
		video.pause();
		video.currentTime = note.t;
		shown = note.x !== undefined && note.version === version ? note : undefined;
		placePin();
	};

	const drawMarkers = () => {
		for (const marker of strip.querySelectorAll(".film-marker"))
			marker.remove();
		const duration = video.duration;
		if (!Number.isFinite(duration) || duration <= 0) return;
		for (const note of listed) {
			if (note.general) continue;
			const marker = button("", "film-marker");
			marker.classList.toggle("film-marker-old", note.version !== version);
			marker.style.left = `${Math.min(note.t / duration, 1) * 100}%`;
			marker.setAttribute(
				"aria-label",
				`Note at ${filmClock(note.t)}${note.version === version ? "" : ` on version ${note.version}`}`,
			);
			marker.title = note.text ?? "";
			marker.addEventListener("click", () => show(note));
			strip.append(marker);
		}
	};

	const drawList = () => {
		list.replaceChildren();
		empty.hidden = listed.length > 0;
		for (const note of listed) {
			const item = make("li", "film-note");
			const top = make("div", "film-note-top");
			const chip = button(
				note.general
					? "Whole film"
					: `${filmClock(note.t)}${note.version === version ? "" : ` · v${note.version}`}`,
				"film-chip",
			);
			if (note.general) chip.disabled = true;
			else chip.addEventListener("click", () => show(note));
			const state = make(
				"span",
				`film-state film-state-${note.state}`,
				note.state === "addressed" ? "Answered" : "Waiting for a reply",
			);
			top.append(chip, state);
			if (note.x !== undefined)
				top.append(make("span", "film-spot", "spot marked"));
			const body = make(
				"p",
				"film-note-text",
				note.text ?? (note.voice ? "(voice note)" : ""),
			);
			item.append(top, body);
			if (note.reply) {
				const reply = make("p", "film-reply");
				reply.append(make("strong", "", "Reply: "), note.reply);
				item.append(reply);
			}
			list.append(item);
		}
	};

	async function refresh() {
		const response = await fetch(`${base}/comments`, {
			headers: { Authorization: `Bearer ${answer}` },
			credentials: "same-origin",
		});
		if (!response.ok) return;
		const { comments } = await response.json();
		listed = comments
			.map((comment) => ({ ...comment, ...parseFilmAnchor(comment.anchor) }))
			.sort((a, b) =>
				a.general !== b.general
					? a.general
						? -1
						: 1
					: (a.t ?? 0) - (b.t ?? 0) || a.createdAt - b.createdAt,
			);
		drawList();
		drawMarkers();
	}

	video.addEventListener("loadedmetadata", () => {
		drawMarkers();
		placePin();
	});
	video.addEventListener("timeupdate", () => {
		const duration = video.duration;
		if (Number.isFinite(duration) && duration > 0)
			playhead.style.left = `${(video.currentTime / duration) * 100}%`;
	});
	video.addEventListener("play", () => {
		shown = undefined;
		placePin();
	});
	new ResizeObserver(placePin).observe(video);
	refresh().catch(() => undefined);
}
openShare().catch((error) => {
	document.getElementById("title").textContent = "Link unavailable";
	document.getElementById("status").textContent = error.message;
});
