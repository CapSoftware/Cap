import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import vm from "node:vm";
import { convertV4MiniflareOptions, Miniflare } from "miniflare";

let runtime;
const owner = "synthetic-owner-token-with-at-least-32-bytes";
const headers = { Authorization: `Bearer ${owner}` };
const deployment = JSON.parse(
	readFileSync(new URL("../wrangler.jsonc", import.meta.url), "utf8"),
);

before(async () => {
	runtime = new Miniflare(
		convertV4MiniflareOptions({
			name: "pages-test",
			modules: true,
			scriptPath: fileURLToPath(new URL("../dist/index.js", import.meta.url)),
			compatibilityDate: "2026-10-25",
			r2Buckets: ["MEDIA"],
			assets: {
				routerConfig: { has_user_worker: true },
				assetConfig: { html_handling: deployment.assets.html_handling },
				directory: fileURLToPath(new URL("../public", import.meta.url)),
				binding: "ASSETS",
				run_worker_first: true,
			},
			bindings: { UPLOAD_TOKEN: owner },
		}),
	);
});
after(async () => runtime?.dispose());

const request = (path, init = {}) =>
	runtime.dispatchFetch(`https://sharing.test${path}`, init);

const PAGE_LIMIT = 8 * 1024 * 1024;
const encoder = new TextEncoder();
const sha256 = (text) =>
	`'sha256-${createHash("sha256").update(text, "utf8").digest("base64")}'`;

const directives = (policy) =>
	Object.fromEntries(
		policy.split(";").map((part) => {
			const [name, ...values] = part.trim().split(/\s+/);
			return [name, values.join(" ")];
		}),
	);

async function prepare(options) {
	return request("/api/v1/shares", {
		method: "POST",
		headers,
		body: JSON.stringify({ title: "Synthetic page", ...options }),
	});
}

async function upload(html, options = {}) {
	const bytes = typeof html === "string" ? encoder.encode(html) : html;
	const created = await prepare({
		contentType: "text/html",
		size: bytes.length,
		expiresInDays: 1,
		...options,
	});
	assert.equal(created.status, 201, await created.clone().text());
	const share = await created.json();
	const part = await request(`/api/v1/shares/${share.id}/parts/1`, {
		method: "PUT",
		headers,
		body: bytes,
	});
	assert.equal(part.status, 200);
	const done = await request(`/api/v1/shares/${share.id}/complete`, {
		method: "POST",
		headers,
		body: JSON.stringify({ parts: [await part.json()] }),
	});
	assert.equal(done.status, 200);
	const token = share.sharePath.split("#")[1];
	const path = `/api/v1/shares/${share.id}`;
	const access = await request(`${path}/access`, {
		method: "POST",
		headers: { Authorization: `Bearer ${token}` },
	});
	assert.equal(access.status, 204);
	const setCookie = access.headers.get("Set-Cookie");
	return {
		...share,
		token,
		path,
		setCookie,
		cookie: { Cookie: setCookie.split(";")[0] },
	};
}

const synthetic = `<!doctype html><html><head><meta charset="utf-8"><title>Synthetic</title>
<style>table{border:1px solid #000}</style></head><body>
<table><tr><td>Synthetic Person</td></tr></table>
<script>document.body.dataset.ready="1"</script>
<script src="https://cdn.example.com/x.js"></script>
<script>\r\nwindow.answer = 42;\r\n</script>
</body></html>`;

test("type allowlist: an HTML page is accepted up to 8 MiB, other active content and larger pages are refused", async () => {
	assert.equal(
		(await prepare({ contentType: "text/html", size: PAGE_LIMIT })).status,
		201,
	);
	assert.equal(
		(await prepare({ contentType: "text/html", size: PAGE_LIMIT + 1 })).status,
		400,
	);
	for (const contentType of [
		"text/html; charset=utf-8",
		"TEXT/HTML",
		"application/xhtml+xml",
		"image/svg+xml",
		"text/javascript",
		"application/pdf",
	]) {
		assert.equal((await prepare({ contentType, size: 4 })).status, 400);
	}
	assert.equal(
		(await prepare({ contentType: "video/mp4", size: PAGE_LIMIT + 1 })).status,
		201,
	);
});

test("page: the link's cookie opens the page as itself, with a page-specific CSP", async () => {
	const share = await upload(synthetic);
	const response = await request(`${share.path}/page`, {
		headers: share.cookie,
	});
	assert.equal(response.status, 200);
	assert.equal(await response.text(), synthetic);
	assert.equal(
		response.headers.get("Content-Type"),
		"text/html; charset=utf-8",
	);
	assert.equal(
		response.headers.get("Cache-Control"),
		"private, no-store, no-transform",
	);
	assert.equal(response.headers.get("Referrer-Policy"), "no-referrer");
	assert.equal(response.headers.get("X-Content-Type-Options"), "nosniff");
	assert.equal(response.headers.get("X-Frame-Options"), "SAMEORIGIN");
	assert.equal(response.headers.get("Access-Control-Allow-Origin"), null);
	assert.equal(response.headers.get("Set-Cookie"), null);
	const policy = directives(response.headers.get("Content-Security-Policy"));
	assert.deepEqual(Object.keys(policy).sort(), [
		"base-uri",
		"connect-src",
		"default-src",
		"font-src",
		"form-action",
		"frame-ancestors",
		"img-src",
		"media-src",
		"sandbox",
		"script-src",
		"style-src",
	]);
	assert.equal(policy.sandbox, "allow-scripts allow-forms");
	assert.equal(response.headers.get("Cross-Origin-Opener-Policy"), null);
	assert.equal(policy["default-src"], "'none'");
	assert.equal(policy["connect-src"], "'self'");
	assert.equal(policy["form-action"], "'self'");
	assert.equal(policy["frame-ancestors"], "'self'");
	assert.equal(policy["base-uri"], "'none'");
	assert.equal(policy["style-src"], "'unsafe-inline'");
	assert.equal(policy["img-src"], "data: blob:");
	assert.equal(policy["font-src"], "data:");
	assert.equal(
		policy["script-src"],
		[
			"'sha256-7ojRbDWqyPt+sb9vni7FhiPAHN+fpbhkaPv2JPdLivg='",
			sha256("\nwindow.answer = 42;\n"),
		].join(" "),
	);
	for (const value of Object.values(policy)) {
		assert.doesNotMatch(value, /https?:|\*|unsafe-eval/);
	}
	assert.doesNotMatch(policy["script-src"], /unsafe-inline|'self'/);
	const head = await request(`${share.path}/page`, {
		method: "HEAD",
		headers: share.cookie,
	});
	assert.equal(head.status, 200);
	assert.equal(
		head.headers.get("Content-Length"),
		`${encoder.encode(synthetic).length}`,
	);
	assert.equal(
		head.headers.get("Content-Security-Policy"),
		response.headers.get("Content-Security-Policy"),
	);
	assert.equal((await head.arrayBuffer()).byteLength, 0);
});

test("page: a page without scripts runs none, and the global CSP still covers everything else", async () => {
	const share = await upload(
		"<!doctype html><style>p{color:red}</style><p>Synthetic</p>",
	);
	const response = await request(`${share.path}/page`, {
		headers: share.cookie,
	});
	assert.equal(
		directives(response.headers.get("Content-Security-Policy"))["script-src"],
		"'none'",
	);
	const viewer = await request(`/s/${share.id}`);
	assert.match(
		viewer.headers.get("Content-Security-Policy"),
		/script-src 'self'; style-src 'self'/,
	);
});

test("page: only a holder of the link reads it, never from a URL token, and other shares have no page", async () => {
	const share = await upload("<p>Synthetic</p>");
	assert.equal((await request(`${share.path}/page`)).status, 404);
	assert.equal(
		(await request(`${share.path}/page?token=${share.token}`)).status,
		404,
	);
	assert.equal(
		(
			await request(`${share.path}/page`, {
				headers: { Cookie: `capux_read=${"0".repeat(64)}` },
			})
		).status,
		404,
	);
	assert.equal(
		(
			await request(`${share.path}/page`, {
				headers: { Authorization: `Bearer ${share.token}` },
			})
		).status,
		200,
	);
	assert.equal(
		(await request(`${share.path}/media?token=${share.token}`)).status,
		404,
	);
	assert.equal(
		(await request(`${share.path}/page`, { method: "HEAD" })).status,
		404,
	);
	const media = await request(`${share.path}/media`, {
		headers: { Authorization: `Bearer ${share.token}` },
	});
	assert.equal(media.status, 200);
	assert.equal(media.headers.get("Content-Disposition"), "attachment");
	assert.equal(
		media.headers.get("Content-Security-Policy"),
		"sandbox; default-src 'none'",
	);
	const created = await request("/api/v1/shares", {
		method: "POST",
		headers,
		body: JSON.stringify({ title: "img", contentType: "image/png", size: 3 }),
	});
	const image = await created.json();
	const part = await request(`/api/v1/shares/${image.id}/parts/1`, {
		method: "PUT",
		headers,
		body: new Uint8Array([1, 2, 3]),
	});
	await request(`/api/v1/shares/${image.id}/complete`, {
		method: "POST",
		headers,
		body: JSON.stringify({ parts: [await part.json()] }),
	});
	assert.equal(
		(
			await request(`/api/v1/shares/${image.id}/page`, {
				headers: {
					Authorization: `Bearer ${image.sharePath.split("#")[1]}`,
				},
			})
		).status,
		404,
	);
});

test("page: a 1-day link expires, its cookie ends with the browser session, and revoking it closes the page at once", async () => {
	const before = Date.now();
	const share = await upload("<p>Synthetic</p>", { expiresInDays: 1 });
	assert.ok(share.expiresAt >= before + 86400000);
	assert.ok(share.expiresAt <= Date.now() + 86400000);
	assert.doesNotMatch(share.setCookie, /Max-Age|Expires/);
	assert.match(share.setCookie, /HttpOnly; Secure; SameSite=Strict/);
	assert.match(share.setCookie, new RegExp(`Path=${share.path}/`));

	const lapsing = await upload("<p>Synthetic</p>");
	const bucket = await runtime.getR2Bucket("MEDIA");
	const manifest = await (await bucket.get(`shares/${lapsing.id}.json`)).json();
	manifest.expiresAt = Date.now() - 1;
	await bucket.put(`shares/${lapsing.id}.json`, JSON.stringify(manifest));
	assert.equal(
		(await request(`${lapsing.path}/page`, { headers: lapsing.cookie })).status,
		404,
	);

	assert.equal(
		(await request(`${share.path}/page`, { headers: share.cookie })).status,
		200,
	);
	assert.equal(
		(await request(share.path, { method: "DELETE", headers: share.cookie }))
			.status,
		401,
	);
	assert.equal(
		(await request(share.path, { method: "DELETE", headers })).status,
		204,
	);
	const revoked = await request(`${share.path}/page`, {
		headers: share.cookie,
	});
	assert.equal(revoked.status, 404);
	assert.doesNotMatch(await revoked.text(), /Synthetic/);
	assert.equal(await bucket.head(`media/${share.id}`), null);
});

const PNG_SIGNATURE = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
const pngOf = (width, height, extra = 0) => {
	const bytes = new Uint8Array(33 + extra);
	bytes.set(PNG_SIGNATURE);
	const view = new DataView(bytes.buffer);
	view.setUint32(8, 13);
	bytes.set(encoder.encode("IHDR"), 12);
	view.setUint32(16, width);
	view.setUint32(20, height);
	return bytes;
};
const meta = (html, key, name) =>
	new RegExp(`<meta ${key}="${name}" content="([^"]*)">`).exec(html)?.[1];

test("page: the link preview names the page and shows a drawn card without any upload", async () => {
	const share = await upload("<title>Synthetic Person</title><p>x</p>", {
		title: "Synthetic program schedule",
		description: "Draft schedule & rota, open on a laptop",
	});
	const viewer = await (await request(`/s/${share.id}`)).text();
	assert.match(viewer, /<title>Synthetic program schedule<\/title>/);
	assert.doesNotMatch(viewer, /Shared recording|Synthetic Person/);
	assert.equal(
		meta(viewer, "property", "og:title"),
		"Synthetic program schedule",
	);
	assert.equal(
		meta(viewer, "property", "og:description"),
		"Draft schedule &amp; rota, open on a laptop",
	);
	assert.equal(
		meta(viewer, "name", "twitter:description"),
		"Draft schedule &amp; rota, open on a laptop",
	);
	assert.equal(
		meta(viewer, "property", "og:image"),
		`https://sharing.test/s/${share.id}/card`,
	);
	assert.equal(meta(viewer, "property", "og:image:width"), "1200");
	assert.equal(meta(viewer, "property", "og:image:height"), "630");
	assert.match(viewer, /<h1 id="title">Synthetic program schedule<\/h1>/);

	const card = await request(`/s/${share.id}/card`);
	assert.equal(card.status, 200);
	assert.equal(card.headers.get("Content-Type"), "image/png");
	const bytes = new Uint8Array(await card.arrayBuffer());
	assert.deepEqual([...bytes.slice(0, 8)], PNG_SIGNATURE);
	const view = new DataView(bytes.buffer);
	assert.deepEqual([view.getUint32(16), view.getUint32(20)], [1200, 630]);
	assert.equal(card.headers.get("Content-Length"), `${bytes.length}`);
	const head = await request(`/s/${share.id}/card`, { method: "HEAD" });
	assert.equal(head.status, 200);

	const plain = await upload("<p>x</p>", { title: "Synthetic plain" });
	const plainViewer = await (await request(`/s/${plain.id}`)).text();
	assert.equal(
		meta(plainViewer, "property", "og:description"),
		"Open the link to view this page.",
	);
	assert.equal((await request(`/s/${plain.id}/card`)).status, 200);

	assert.equal(
		(await request(share.path, { method: "DELETE", headers })).status,
		204,
	);
	assert.equal((await request(`/s/${share.id}/card`)).status, 404);
	const revoked = await (await request(`/s/${share.id}`)).text();
	assert.doesNotMatch(revoked, /Synthetic program/);
});

test("page: a drawn card is kept until revocation, and a title the card font cannot draw gets the generic card", async () => {
	const bucket = await runtime.getR2Bucket("MEDIA");
	const share = await upload("<p>x</p>", { title: "Synthetic cached" });
	const first = new Uint8Array(
		await (await request(`/s/${share.id}/card`)).arrayBuffer(),
	);
	const stored = await bucket.get(`generated-cards/${share.id}`);
	assert.deepEqual([...new Uint8Array(await stored.arrayBuffer())], [...first]);
	const second = new Uint8Array(
		await (await request(`/s/${share.id}/card`)).arrayBuffer(),
	);
	assert.deepEqual([...second], [...first]);
	assert.equal(
		(await request(share.path, { method: "DELETE", headers })).status,
		204,
	);
	assert.equal(await bucket.head(`generated-cards/${share.id}`), null);

	const foreign = await upload("<p>x</p>", { title: "Синтетика 日本語" });
	const card = await request(`/s/${foreign.id}/card`);
	assert.equal(card.status, 200);
	assert.equal(card.headers.get("Content-Type"), "image/png");
	const generic = await (await request("/card.png")).arrayBuffer();
	assert.deepEqual(
		[...new Uint8Array(await card.arrayBuffer())],
		[...new Uint8Array(generic)],
	);
	assert.equal(await bucket.head(`generated-cards/${foreign.id}`), null);
});

test("page: an uploaded preview must be a PNG of at most 1 MiB, and is served without the key", async () => {
	const created = await prepare({
		contentType: "text/html",
		size: 8,
		title: "Synthetic previewed page",
	});
	const pending = await created.json();
	const put = (body, extra = headers) =>
		request(`/api/v1/shares/${pending.id}/card`, {
			method: "PUT",
			headers: extra,
			body,
		});
	assert.equal((await put(pngOf(1200, 630), {})).status, 401);
	assert.equal(
		(await put(new Uint8Array([0xff, 0xd8, 0xff, 0xe0, 1, 2]))).status,
		400,
	);
	assert.equal((await put(pngOf(1200, 630, 1024 * 1024))).status, 413);
	assert.equal((await put(pngOf(1200, 630))).status, 204);
	assert.equal((await request(`/s/${pending.id}/card`)).status, 404);
	const part = await request(`/api/v1/shares/${pending.id}/parts/1`, {
		method: "PUT",
		headers,
		body: encoder.encode("<p>x</p>"),
	});
	await request(`/api/v1/shares/${pending.id}/complete`, {
		method: "POST",
		headers,
		body: JSON.stringify({ parts: [await part.json()] }),
	});
	const card = await request(`/s/${pending.id}/card`);
	assert.equal(card.status, 200);
	assert.deepEqual(
		[...new Uint8Array(await card.arrayBuffer())],
		[...pngOf(1200, 630)],
	);
	assert.equal((await put(pngOf(600, 315))).status, 204);
	const viewer = await (await request(`/s/${pending.id}`)).text();
	assert.equal(meta(viewer, "property", "og:image:width"), "600");
	assert.equal(meta(viewer, "property", "og:image:height"), "315");
	assert.equal(meta(viewer, "property", "og:image:type"), "image/png");
});

test("page: a description is one plain line, for page shares only, and the create response carries an absolute link", async () => {
	for (const description of [7, "x".repeat(201), "line\nbreak", "a‮b"]) {
		assert.equal(
			(await prepare({ contentType: "text/html", size: 4, description }))
				.status,
			400,
		);
	}
	assert.equal(
		(await prepare({ contentType: "image/png", size: 4, description: "x" }))
			.status,
		400,
	);
	const created = await prepare({
		contentType: "text/html",
		size: 4,
		description: "  Synthetic line  ",
	});
	assert.equal(created.status, 201);
	const body = await created.json();
	assert.equal(body.shareUrl, `https://sharing.test${body.sharePath}`);
	const manifest = await (
		await (await runtime.getR2Bucket("MEDIA")).get(`shares/${body.id}.json`)
	).json();
	assert.equal(manifest.description, "Synthetic line");
});

test("page: reopening the page address never shows JSON: a navigation goes back to the viewer, anything else gets a plain page", async () => {
	const share = await upload("<p>Synthetic</p>");
	const navigation = await request(`${share.path}/page`, {
		headers: { "Sec-Fetch-Dest": "document" },
		redirect: "manual",
	});
	assert.equal(navigation.status, 302);
	assert.equal(navigation.headers.get("Location"), `/s/${share.id}`);
	for (const path of [
		`${share.path}/page`,
		"/api/v1/shares/00000000-0000-0000-0000-000000000000/page",
	]) {
		const response = await request(path);
		assert.equal(response.status, 404);
		assert.match(response.headers.get("Content-Type"), /^text\/html/);
		const text = await response.text();
		assert.match(text, /Open the original link/);
		assert.doesNotMatch(text, /Share unavailable|\{"error"/);
		assert.match(
			response.headers.get("Content-Security-Policy"),
			/frame-ancestors 'self'/,
		);
	}
	const framed = await request(`${share.path}/page`, {
		headers: { ...share.cookie, "Sec-Fetch-Dest": "iframe" },
	});
	assert.equal(framed.status, 200);
	assert.equal(await framed.text(), "<p>Synthetic</p>");
});

test("page: a page published before framing was allowed is still framed by its viewer", async () => {
	const share = await upload("<p>Synthetic</p>");
	const bucket = await runtime.getR2Bucket("MEDIA");
	const manifest = await (await bucket.get(`shares/${share.id}.json`)).json();
	manifest.pageCsp = manifest.pageCsp.replace(
		"frame-ancestors 'self'",
		"frame-ancestors 'none'",
	);
	await bucket.put(`shares/${share.id}.json`, JSON.stringify(manifest));
	const response = await request(`${share.path}/page`, {
		headers: share.cookie,
	});
	assert.equal(
		directives(response.headers.get("Content-Security-Policy"))[
			"frame-ancestors"
		],
		"'self'",
	);
});

function viewerFrame(context) {
	let shown;
	const done = new Promise((resolve) => {
		shown = resolve;
	});
	const frame = {
		attributes: {},
		setAttribute(name, value) {
			this.attributes[name] = value;
		},
	};
	const document = {
		title: "",
		body: { className: "", replaceChildren: (child) => shown(child) },
		getElementById: () => ({ textContent: "" }),
		createElement: (name) => (name === "iframe" ? frame : {}),
	};
	vm.runInNewContext(
		readFileSync(new URL("../public/viewer.js", import.meta.url), "utf8"),
		{ ...context, document },
	);
	return done.then((child) => ({ frame: child, document }));
}

test("the viewer keeps its own address and shows a page share in a sandboxed frame", async () => {
	const id = "11111111-2222-3333-4444-555555555555";
	const calls = [];
	const { frame, document } = await viewerFrame({
		location: {
			pathname: `/s/${id}`,
			hash: "#abc",
			replace: () => assert.fail("the viewer must not navigate away"),
		},
		fetch: async (url, init) => {
			calls.push([url, init?.method ?? "GET"]);
			return url.endsWith("/metadata")
				? {
						ok: true,
						json: async () => ({
							title: "T",
							contentType: "text/html",
							expiresAt: 1,
						}),
					}
				: { ok: true };
		},
		Object,
		Date,
	});
	assert.equal(frame.src, `/api/v1/shares/${id}/page`);
	assert.equal(frame.attributes.sandbox, "allow-scripts allow-forms");
	assert.equal(frame.title, "T");
	assert.equal(frame.className, "page");
	assert.equal(document.title, "T");
	assert.equal(document.body.className, "page-view");
	assert.deepEqual(calls, [
		[`/api/v1/shares/${id}/access`, "POST"],
		[`/api/v1/shares/${id}/metadata`, "GET"],
	]);
});

test("page: a page that is not UTF-8 is refused at completion and leaves nothing behind", async () => {
	const latin1 = new Uint8Array([
		...encoder.encode("<p>Jos"),
		0xe9,
		...encoder.encode("</p>"),
	]);
	const created = await prepare({
		contentType: "text/html",
		size: latin1.length,
		expiresInDays: 1,
	});
	const share = await created.json();
	const part = await request(`/api/v1/shares/${share.id}/parts/1`, {
		method: "PUT",
		headers,
		body: latin1,
	});
	const done = await request(`/api/v1/shares/${share.id}/complete`, {
		method: "POST",
		headers,
		body: JSON.stringify({ parts: [await part.json()] }),
	});
	assert.equal(done.status, 415);
	const bucket = await runtime.getR2Bucket("MEDIA");
	assert.equal(await bucket.head(`media/${share.id}`), null);
	assert.equal(
		(
			await request(`/api/v1/shares/${share.id}/access`, {
				method: "POST",
				headers: { Authorization: `Bearer ${share.sharePath.split("#")[1]}` },
			})
		).status,
		404,
	);
});

test("page: a byte-order mark is kept, and at most 32 distinct inline scripts are allowed", async () => {
	const scripts = Array.from(
		{ length: 40 },
		(_, i) => `<script>window.n${i}=${i}</script>`,
	).join("");
	const html = `\uFEFF<p>Jos\u00e9</p><script>window.n0=0</script>${scripts}`;
	const share = await upload(html);
	const response = await request(`${share.path}/page`, {
		headers: share.cookie,
	});
	const bytes = new Uint8Array(await response.arrayBuffer());
	assert.deepEqual(bytes, encoder.encode(html));
	const allowed = directives(response.headers.get("Content-Security-Policy"))[
		"script-src"
	].split(" ");
	assert.equal(allowed.length, 32);
	assert.equal(new Set(allowed).size, 32);
	assert.equal(allowed[0], sha256("window.n0=0"));
	assert.equal(allowed[31], sha256("window.n31=31"));
});

test("page: the viewer and shared page are sent no-transform, with a favicon and the shared voice recorder", async () => {
	const share = await upload(synthetic);
	const id = share.path.split("/").at(-1);
	const viewer = await request(`/s/${id}`);
	assert.equal(viewer.status, 200);
	assert.match(viewer.headers.get("Cache-Control"), /\bno-transform\b/);
	const html = await viewer.text();
	assert.match(html, /<link rel="icon" href="\/icon.png"/);
	assert.ok(
		html.indexOf("/vendor/voice-recorder.js") < html.indexOf("/viewer.js"),
		"the recorder loads before the viewer",
	);
	const icon = await request("/favicon.ico");
	assert.equal(icon.status, 200);
	assert.equal(icon.headers.get("Content-Type"), "image/png");
	assert.equal(icon.headers.get("Cache-Control"), "private, no-store");
	const recorder = await request("/vendor/voice-recorder.js");
	assert.equal(recorder.status, 200);
	const context = { navigator: {} };
	vm.runInNewContext(await recorder.text(), context);
	assert.equal(typeof context.ShareVoice.VoiceRecorder, "function");
	assert.equal(context.ShareVoice.MAX_VOICE_MS, 120_000);
	assert.equal(context.ShareVoice.voiceSupported(), false);
});
