const scan = document.querySelector("#scan");
const statusText = document.querySelector("#status");
const results = document.querySelector("ul");
const downloads = new Set();

function openSpool() {
	return new Promise((resolve, reject) => {
		const request = indexedDB.open("cap-recording-spool");
		let missing = false;
		request.onupgradeneeded = () => {
			missing = true;
			request.transaction.abort();
		};
		request.onerror = () => {
			if (missing) resolve(null);
			else reject(request.error);
		};
		request.onsuccess = () => resolve(request.result);
	});
}

function read(request) {
	return new Promise((resolve, reject) => {
		request.onsuccess = () => resolve(request.result);
		request.onerror = () => reject(request.error);
	});
}

async function findRecordings() {
	const db = await openSpool();
	if (!db) return [];
	try {
		const hasSessions = db.objectStoreNames.contains("sessions");
		const tx = db.transaction(
			hasSessions ? ["sessions", "chunks"] : ["chunks"],
			"readonly",
		);
		const [sessions, keys] = await Promise.all([
			hasSessions ? read(tx.objectStore("sessions").getAll()) : [],
			read(tx.objectStore("chunks").getAllKeys()),
		]);
		const recordings = new Map(
			sessions.map((session) => [session.sessionId, { session, count: 0 }]),
		);
		for (const [id] of keys) {
			const entry = recordings.get(id) ?? {
				session: { sessionId: id },
				count: 0,
			};
			entry.count++;
			recordings.set(id, entry);
		}
		return [...recordings.values()].sort(
			(a, b) => (b.session.createdAt ?? 0) - (a.session.createdAt ?? 0),
		);
	} finally {
		db.close();
	}
}

async function readRecording(id) {
	const db = await openSpool();
	if (!db) throw new Error("Backup unavailable");
	try {
		const store = db.transaction("chunks", "readonly").objectStore("chunks");
		const range = IDBKeyRange.bound([id, 0], [id, Number.MAX_SAFE_INTEGER]);
		return await read(store.getAll(range));
	} finally {
		db.close();
	}
}

function fileSize(bytes) {
	if (bytes < 1024) return `${bytes} bytes`;
	const mb = bytes >= 1024 * 1024;
	const size = bytes / (mb ? 1024 * 1024 : 1024);
	return `${size.toLocaleString(undefined, { maximumFractionDigits: 1 })} ${mb ? "MB" : "KB"}`;
}

async function prepare(session, button, detail) {
	button.disabled = true;
	button.textContent = "Preparing…";
	try {
		const chunks = await readRecording(session.sessionId);
		if (!button.isConnected) return;
		const parts = chunks.filter(
			(chunk) => chunk.blob instanceof Blob && chunk.blob.size > 0,
		);
		if (!parts.length) throw new Error("No video data");
		const mime = session.mimeType || parts[0].blob.type;
		const extension = mime?.startsWith("video/mp4") ? "mp4" : "webm";
		const video = new Blob(
			parts.map((part) => part.blob),
			{
				type: `video/${extension}`,
			},
		);
		const incomplete =
			parts.some((part, i) => part.index !== i) ||
			parts.length !== session.chunkCount ||
			video.size !== session.totalBytes;
		const recent = Date.now() - session.updatedAt < 3 * 60 * 1000;
		detail.textContent = [
			fileSize(video.size),
			extension === "mp4" ? "MP4" : "WebM",
			incomplete
				? "Some parts or details are missing. Keep the file even if it won’t play."
				: recent
					? "This recording may still be active. This copy includes only what was saved so far."
					: "",
		]
			.filter(Boolean)
			.join(" · ");
		const link = document.createElement("a");
		link.href = URL.createObjectURL(video);
		downloads.add(link.href);
		link.download = `cap-recording-${Number(session.createdAt) || Date.now()}.${extension}`;
		link.textContent = "Download";
		button.replaceWith(link);
	} catch {
		detail.textContent =
			"Couldn’t read the saved video. Keep the recorder tab open and contact Cap support.";
		button.textContent = "Try again";
		button.disabled = false;
	}
}

function showRecording({ session, count }, index) {
	const item = document.createElement("li");
	const title = document.createElement("strong");
	title.textContent = session.createdAt
		? new Date(session.createdAt).toLocaleString()
		: `Recording ${index + 1} (date unknown)`;
	const detail = document.createElement("p");
	detail.setAttribute("role", "status");
	item.append(title, detail);
	results.append(item);
	if (!count) {
		detail.textContent =
			"The browser has a record of this session, but no video data.";
		return;
	}
	detail.textContent = session.totalBytes
		? fileSize(session.totalBytes)
		: "Saved video found";
	const button = document.createElement("button");
	button.type = "button";
	button.textContent = "Prepare download";
	button.addEventListener("click", () => prepare(session, button, detail));
	item.append(button);
	return () => prepare(session, button, detail);
}

async function checkBrowser() {
	scan.disabled = true;
	statusText.textContent = "Checking this browser…";
	results.replaceChildren();
	for (const url of downloads) URL.revokeObjectURL(url);
	downloads.clear();
	try {
		const recordings = await findRecordings();
		const available = recordings.map(showRecording).filter(Boolean);
		if (available.length === 1) await available[0]();
		statusText.textContent = recordings.length
			? "Keep the original tab open until you’ve checked your download."
			: "No saved recordings found in this browser profile. Check the original recorder tab and your Downloads folder. If you used the Cap extension, check Recovered recordings in its options.";
	} catch {
		statusText.textContent =
			"Couldn’t access browser storage. Keep the recorder tab open and check that this is the browser profile you recorded with.";
	} finally {
		scan.textContent = "Check again";
		scan.disabled = false;
	}
}

if (window.top === window) {
	scan.disabled = false;
	scan.addEventListener("click", checkBrowser);
} else {
	statusText.textContent = "Open this page in a new tab to check this browser.";
}
