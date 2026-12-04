import { readFile } from "node:fs/promises";
import { expect, type Page, test } from "@playwright/test";

const SERVER = "http://localhost:8787";
const SHARE = "11111111-2222-3333-4444-555555555555";
const publicDir = new URL("../../../apps/cloud/public/", import.meta.url);

const PAGE = `<!doctype html><html><body><p id="out">waiting</p><script>
const out = document.getElementById("out");
addEventListener("message", (event) => {
	const data = event.data || {};
	if (data.type === "share:voice" && data.available)
		parent.postMessage({ type: "share:record", anchor: "general", label: "the rota" }, "*");
	if (data.type === "share:recorded")
		out.textContent = JSON.stringify({
			anchor: data.anchor,
			contentType: data.contentType,
			blobType: data.blob.type,
			size: data.blob.size,
			durationMs: data.durationMs,
		});
	if (data.type === "share:record-failed" || data.type === "share:record-cancelled")
		out.textContent = data.type + " " + data.reason;
});
</script></body></html>`;

async function serveViewer(page: Page) {
	const assets: Record<string, [string, string]> = {
		[`/s/${SHARE}`]: ["viewer.html", "text/html"],
		"/viewer.js": ["viewer.js", "text/javascript"],
		"/vendor/voice-recorder.js": [
			"vendor/voice-recorder.js",
			"text/javascript",
		],
		"/style.css": ["style.css", "text/css"],
	};
	await page.route(`${SERVER}/**`, async (route) => {
		const path = new URL(route.request().url()).pathname;
		const asset = assets[path];
		if (asset)
			return route.fulfill({
				body: await readFile(new URL(asset[0], publicDir)),
				contentType: asset[1],
			});
		if (path === `/api/v1/shares/${SHARE}/access`)
			return route.fulfill({ status: 204 });
		if (path === `/api/v1/shares/${SHARE}/metadata`)
			return route.fulfill({
				contentType: "application/json",
				body: JSON.stringify({
					id: SHARE,
					title: "Rota",
					contentType: "text/html",
					expiresAt: Date.now() + 86_400_000,
					comments: true,
				}),
			});
		if (path === `/api/v1/shares/${SHARE}/page`)
			return route.fulfill({ body: PAGE, contentType: "text/html" });
		return route.fulfill({ status: 404, body: "" });
	});
}

test("the share viewer records a voice note for its page with the shared recorder", async ({
	page,
}) => {
	await serveViewer(page);
	await page.goto(`${SERVER}/s/${SHARE}#key`);
	const panel = page.getByRole("dialog", { name: "Voice note" });
	await expect(panel).toContainText("Record a voice note about: the rota");
	await panel.getByRole("button", { name: "Start recording" }).click();
	await expect(panel).toContainText("Recording…");
	await page.waitForTimeout(1500);
	await panel.getByRole("button", { name: "Stop" }).click();
	await expect(panel).toContainText(/Voice note recorded \(0:0[1-3]\)/);
	await panel.getByRole("button", { name: "Use this recording" }).click();
	await expect(panel).toBeHidden();
	const frame = page.frameLocator("iframe.page");
	await expect(frame.locator("#out")).toContainText("general");
	const result = JSON.parse((await frame.locator("#out").textContent()) ?? "");
	expect(result.contentType).toMatch(/^audio\/(webm|mp4)$/);
	expect(result.blobType).toBe(result.contentType);
	expect(result.size).toBeGreaterThan(100);
	expect(result.durationMs).toBeGreaterThan(1000);
});

test("cancelling the viewer's voice panel tells the page and keeps no recording", async ({
	page,
}) => {
	await serveViewer(page);
	await page.goto(`${SERVER}/s/${SHARE}#key`);
	const panel = page.getByRole("dialog", { name: "Voice note" });
	await panel.getByRole("button", { name: "Start recording" }).click();
	await expect(panel).toContainText("Recording…");
	await panel.getByRole("button", { name: "Cancel" }).click();
	await expect(panel).toBeHidden();
	await expect(page.frameLocator("iframe.page").locator("#out")).toHaveText(
		"share:record-cancelled cancelled",
	);
});
