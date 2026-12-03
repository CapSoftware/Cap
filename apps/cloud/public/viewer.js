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
}

async function openShare() {
	const id = trimStray(location.pathname).split("/").at(-1);
	const base = `/api/v1/shares/${id}`;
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
			token && share.questions ? `#answer=${await answerToken(token)}` : "";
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
