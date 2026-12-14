import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { convertV4MiniflareOptions, Miniflare } from "miniflare";
import fork from "../../../crates/fork-brand/brand.json" with { type: "json" };

let runtime;
const owner = "synthetic-owner-token-with-at-least-32-bytes";
const publisher = "synthetic-publish-token-with-at-least-32-bytes";
const headers = { Authorization: `Bearer ${owner}` };

before(async () => {
	runtime = new Miniflare(
		convertV4MiniflareOptions({
			name: "share-brands-test",
			modules: true,
			scriptPath: fileURLToPath(new URL("../dist/index.js", import.meta.url)),
			compatibilityDate: "2026-10-25",
			r2Buckets: ["MEDIA"],
			assets: {
				routerConfig: { has_user_worker: true },
				assetConfig: { html_handling: "none" },
				directory: fileURLToPath(new URL("../public", import.meta.url)),
				binding: "ASSETS",
				run_worker_first: true,
			},
			bindings: { UPLOAD_TOKEN: owner, PUBLISH_TOKEN: publisher },
		}),
	);
});
after(async () => runtime?.dispose());

const request = (path, init = {}) =>
	runtime.dispatchFetch(`https://sharing.test${path}`, init);

async function share(options = {}, type = "text/html") {
	const bytes = new TextEncoder().encode(
		type === "text/html" ? "<!doctype html><title>x</title><p>hi</p>" : "mp4",
	);
	const created = await request("/api/v1/shares", {
		method: "POST",
		headers,
		body: JSON.stringify({
			title: "Daily briefing",
			contentType: type,
			size: bytes.length,
			expiresInDays: 1,
			...options,
		}),
	});
	assert.equal(created.status, 201, await created.clone().text());
	const made = await created.json();
	const part = await request(`/api/v1/shares/${made.id}/parts/1`, {
		method: "PUT",
		headers,
		body: bytes,
	});
	const done = await request(`/api/v1/shares/${made.id}/complete`, {
		method: "POST",
		headers,
		body: JSON.stringify({ parts: [await part.json()] }),
	});
	assert.equal(done.status, 200);
	return made;
}

const viewer = async (made) => (await request(`/s/${made.id}`)).text();
const setBrand = (made, brand, token = owner) =>
	request(`/api/v1/shares/${made.id}/brand`, {
		method: "PUT",
		headers: { Authorization: `Bearer ${token}` },
		body: JSON.stringify({ brand }),
	});

const wears = (html, id, name, home, icon) => {
	assert.match(html, new RegExp(`<body data-brand="${id}">`));
	assert.match(html, new RegExp(`<a class="brand" href="${home.replace(/[.]/g, "\\.")}"><img src="${icon}"`));
	assert.match(html, new RegExp(`<meta property="og:site_name" content="${name}">`));
	assert.match(html, new RegExp(`<meta name="twitter:image" content="https://sharing.test/s/[a-f0-9-]+/card\\?v=${id}">`));
	assert.equal(html.includes(`Shared with ${fork.display_name}`), false);
};

test("a brand named on create is stored and worn by the viewer, tab icon, tags and card", async () => {
	for (const [id, name, home] of [
		["sengi", "Sengi", "https://sengi.run"],
		["mezze", "Mezze", "https://mezze.sh"],
		["potluck", "Potluck", "https://potluck.sh"],
		["jacks", "jacks", "https://jacks.med"],
	]) {
		const made = await share({ brand: id });
		const html = await viewer(made);
		const icon = id === "jacks" ? "/brands/jacks/icon.svg" : `/brands/${id}/icon.png`;
		wears(html, id, name, home, icon);
		assert.match(html, new RegExp(`<link rel="icon" href="${icon.replace(/[.]/g, "\\.")}"`));
		const card = await request(`/s/${made.id}/card?v=${id}`);
		assert.equal(card.status, 200);
		assert.equal(card.headers.get("Content-Type"), "image/png");
		const again = await request(`/s/${made.id}/card`);
		assert.deepEqual(
			Buffer.from(await card.arrayBuffer()),
			Buffer.from(await again.arrayBuffer()),
		);
	}
});

test("cards differ between brands", async () => {
	const a = await share({ brand: "sengi" });
	const b = await share({ brand: "potluck" });
	const [ca, cb] = await Promise.all(
		[a, b].map(async (made) =>
			Buffer.from(await (await request(`/s/${made.id}/card`)).arrayBuffer()),
		),
	);
	assert.notDeepEqual(ca, cb);
});

test("a branded video share shows the brand's fallback card and never draws its title", async () => {
	const made = await share({ brand: "mezze" }, "video/mp4");
	const html = await viewer(made);
	assert.match(html, /og:image" content="https:\/\/sharing\.test\/brands\/mezze\/card\.png"/);
	assert.match(html, /<body data-brand="mezze">/);
	assert.equal((await request(`/s/${made.id}/card`)).status, 404);
});

test("a share cannot be branded before it is published", async () => {
	const created = await request("/api/v1/shares", {
		method: "POST",
		headers,
		body: JSON.stringify({ title: "t", contentType: "video/mp4", size: 3 }),
	});
	const made = await created.json();
	assert.equal((await setBrand(made, "sengi")).status, 409);
});

test("a share without a brand looks exactly as before", async () => {
	const made = await share();
	const html = await viewer(made);
	assert.match(html, new RegExp(`<body data-brand="${fork.slug}">`));
	assert.match(html, new RegExp(`og:site_name" content="${fork.display_name}"`));
	assert.match(html, /<a class="brand" href="\/"><img src="\/icon\.png"/);
	assert.match(html, /twitter:image" content="https:\/\/sharing\.test\/s\/[a-f0-9-]+\/card">/);
	const plainVideo = await share({}, "video/mp4");
	assert.equal((await request(`/s/${plainVideo.id}/card`)).status, 404);
});

test("an unknown brand is ignored on create and refused on re-brand", async () => {
	for (const brand of ["nope", 7, "__proto__", "constructor", "toString"]) {
		const made = await share({ brand });
		assert.match(await viewer(made), new RegExp(`<body data-brand="${fork.slug}">`));
	}
	const made = await share();
	assert.equal((await setBrand(made, "nope")).status, 400);
	assert.equal((await setBrand(made, "toString")).status, 400);
	assert.match(await viewer(made), new RegExp(`<body data-brand="${fork.slug}">`));
});

test("an upload-credential holder can re-brand and clear a share; others cannot", async () => {
	const made = await share();
	assert.equal((await setBrand(made, "sengi", "wrong-token-wrong-token-wrong-token-1")).status, 401);
	assert.equal((await setBrand(made, "sengi", publisher)).status, 401);
	const readKey = made.sharePath.split("#")[1];
	assert.equal((await setBrand(made, "sengi", readKey)).status, 401);
	const anonymous = await request(`/api/v1/shares/${made.id}/brand`, {
		method: "PUT",
		body: JSON.stringify({ brand: "sengi" }),
	});
	assert.equal(anonymous.status, 401);
	assert.match(await viewer(made), new RegExp(`<body data-brand="${fork.slug}">`));

	const first = await setBrand(made, "sengi");
	assert.equal(first.status, 200);
	assert.deepEqual(await first.json(), { id: made.id, brand: "sengi" });
	wears(await viewer(made), "sengi", "Sengi", "https://sengi.run", "/brands/sengi/icon.png");
	const sengiCard = Buffer.from(await (await request(`/s/${made.id}/card`)).arrayBuffer());

	assert.equal((await setBrand(made, "potluck")).status, 200);
	wears(await viewer(made), "potluck", "Potluck", "https://potluck.sh", "/brands/potluck/icon.png");
	const potluckCard = Buffer.from(await (await request(`/s/${made.id}/card`)).arrayBuffer());
	assert.notDeepEqual(sengiCard, potluckCard);

	assert.equal((await setBrand(made, null)).status, 200);
	assert.match(await viewer(made), new RegExp(`<body data-brand="${fork.slug}">`));
});

test("re-branding an unknown share is a 404", async () => {
	const response = await request(`/api/v1/shares/${crypto.randomUUID()}/brand`, {
		method: "PUT",
		headers,
		body: JSON.stringify({ brand: "sengi" }),
	});
	assert.equal(response.status, 404);
});
