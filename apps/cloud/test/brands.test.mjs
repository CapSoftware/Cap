import assert from "node:assert/strict";
import { after, test } from "node:test";
import { fileURLToPath } from "node:url";
import { convertV4MiniflareOptions, Miniflare } from "miniflare";
import fork from "../../../crates/fork-brand/brand.json" with { type: "json" };

const APP = fork.display_name;

const owner = "synthetic-owner-token-with-at-least-32-bytes";
const publisher = "synthetic-publish-token-with-at-least-32-bytes";
const ORIGIN = "https://sharing.test";
const runtimes = [];

const options = (name, bindings) =>
	convertV4MiniflareOptions({
			name: `brands-test-${runtimes.length}`,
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
			bindings: { UPLOAD_TOKEN: owner, PUBLISH_TOKEN: publisher, ...bindings },
	});

function worker(bindings) {
	const name = `brands-test-${runtimes.length}`;
	const runtime = new Miniflare(options(name, bindings));
	runtime.rebind = (next) => runtime.setOptions(options(name, next));
	runtimes.push(runtime);
	return runtime;
}

after(async () => {
	for (const each of runtimes) await each.dispose();
});

const call = (on, path, token, init = {}) =>
	on.dispatchFetch(`${ORIGIN}${path}`, {
		redirect: "manual",
		...init,
		headers: {
			...(token ? { Authorization: `Bearer ${token}` } : {}),
			...(init.body ? { "Content-Type": "application/json" } : {}),
		},
	});

let nextSlug = 1;
async function space(on, token, extra = {}) {
	const slug = `brand-space-${nextSlug++}`;
	const response = await call(on, "/api/v1/spaces", token, {
		method: "POST",
		body: JSON.stringify({ slug, title: "Block Studio", ...extra }),
	});
	return { slug, status: response.status, body: await response.json() };
}

const viewer = async (on, slug) =>
	(await call(on, `/${slug}`)).text();

const card = async (on, slug) => {
	const response = await call(on, `/${slug}/card`);
	assert.equal(response.status, 200);
	assert.equal(response.headers.get("Content-Type"), "image/png");
	return Buffer.from(await response.arrayBuffer());
};

const wearsJacks = (html) => {
	assert.match(html, /<link rel="icon" href="\/brands\/jacks\/icon\.svg" type="image\/svg\+xml">/);
	assert.match(html, /<a class="brand" href="https:\/\/jacks\.med"><img src="\/brands\/jacks\/icon\.svg"/);
	assert.match(html, /<meta property="og:site_name" content="jacks">/);
	assert.match(html, /Shared with jacks/);
	assert.equal(html.includes(APP), false);
};

test("brands: the publish key's spaces wear PUBLISH_BRAND; owner spaces wear the default brand unless they name one", async () => {
	const on = worker({ PUBLISH_BRAND: "jacks" });
	const studio = await space(on, publisher);
	assert.equal(studio.status, 201);
	wearsJacks(await viewer(on, studio.slug));

	const own = await space(on, owner);
	const ownHtml = await viewer(on, own.slug);
	assert.match(ownHtml, /<link rel="icon" href="\/icon\.png" type="image\/png">/);
	assert.ok(ownHtml.includes(`Shared with ${APP}`));
	assert.doesNotMatch(ownHtml, /jacks/);
	assert.notDeepEqual(await card(on, studio.slug), await card(on, own.slug));

	const named = await space(on, owner, { brand: "jacks" });
	assert.equal(named.status, 201);
	wearsJacks(await viewer(on, named.slug));
	assert.deepEqual(await card(on, named.slug), await card(on, studio.slug));

	const unknown = await space(on, owner, { brand: "acme" });
	assert.equal(unknown.status, 400);
	assert.equal(unknown.body.error, `A brand is one of ${fork.slug}, jacks, sengi, mezze, potluck.`);

	const overridden = await space(on, publisher, { brand: fork.slug });
	assert.equal(overridden.status, 400);
	assert.equal(overridden.body.error, "With this key, the brand is fixed.");
	assert.equal((await space(on, publisher, { brand: "jacks" })).status, 201);
});

test("brands: a publish-key space made before brands wears PUBLISH_BRAND once it is set", async () => {
	const on = worker({});
	const old = await space(on, publisher);
	assert.equal(old.status, 201);
	assert.ok((await viewer(on, old.slug)).includes(`Shared with ${APP}`));
	const view = await call(on, `/api/v1/spaces/${old.slug}`, owner);
	assert.equal((await view.json()).brand, null);

	await on.rebind({ PUBLISH_BRAND: "jacks" });
	wearsJacks(await viewer(on, old.slug));
});
