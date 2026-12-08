import { Hono } from "hono";
import { describe, expect, it } from "vitest";
import {
	desktopClientInfo,
	desktopStopsAtFreeLimit,
	FREE_LIMIT_STOP_VERSION,
} from "@/utils/desktop";

const APP_FEATURES = "googleDriveUpload,gpui";

const app = new Hono().get("/", (c) => {
	const client = desktopClientInfo(c.req);
	return c.json({
		client: client ?? null,
		stops: desktopStopsAtFreeLimit(client),
	});
});

async function read(headers: Record<string, string>) {
	const response = await app.request("/", { headers });
	return (await response.json()) as {
		client: { version: string; gpui: boolean } | null;
		stops: boolean;
	};
}

describe("desktop builds that stop at the free limit", () => {
	it("starts at the 0.7.0 release", () => {
		expect(FREE_LIMIT_STOP_VERSION).toEqual([0, 7, 0]);
	});

	it.each<[string, string, boolean]>([
		["the 0.7.0 release", "0.7.0", true],
		["a later patch", "0.7.1", true],
		["a later minor", "0.8.0", true],
		["a later major", "1.0.0", true],
		["a v-prefixed release", "v0.7.0", true],
		["build metadata on the release", "0.7.0+20261210", true],
		["a nightly after the 0.7.0 release", "0.7.1-nightly.202612110300", true],
		["a 0.6.4 build", "0.6.4", false],
		["a 0.6.4 nightly", "0.6.4-nightly.202612060300", false],
		["the 0.6.3 release", "0.6.3", false],
		["an older release", "0.5.9", false],
		["a 0.7.0 nightly", "0.7.0-nightly.202612060300", false],
		["a 0.7.0 beta", "0.7.0-beta.1", false],
		["a v-prefixed 0.7.0 prerelease", "v0.7.0-rc.1", false],
		["a dev build with no version", "0.0.0", false],
	])("%s from the desktop app", async (_, version, stops) => {
		const result = await read({
			"X-Cap-Desktop-Version": version,
			"X-Cap-Desktop-Features": APP_FEATURES,
		});
		expect(result.client).toEqual({ version, gpui: true });
		expect(result.stops).toBe(stops);
	});

	it.each<[string, Record<string, string>]>([
		["no desktop headers, as the CLI sends", {}],
		[
			"a version without the gpui feature",
			{ "X-Cap-Desktop-Version": "0.7.0" },
		],
		[
			"a version with other features only",
			{
				"X-Cap-Desktop-Version": "0.7.0",
				"X-Cap-Desktop-Features": "googleDriveUpload",
			},
		],
		[
			"a feature list that only contains gpui as a substring",
			{
				"X-Cap-Desktop-Version": "0.7.0",
				"X-Cap-Desktop-Features": "googleDriveUpload,notgpui",
			},
		],
		[
			"the gpui feature without a version",
			{ "X-Cap-Desktop-Features": APP_FEATURES },
		],
		[
			"a malformed version",
			{
				"X-Cap-Desktop-Version": "0.6",
				"X-Cap-Desktop-Features": APP_FEATURES,
			},
		],
		[
			"a script in the version",
			{
				"X-Cap-Desktop-Version": "<script>",
				"X-Cap-Desktop-Features": APP_FEATURES,
			},
		],
		[
			"an overlong version",
			{
				"X-Cap-Desktop-Version": "0.7.0-".concat("a".repeat(41)),
				"X-Cap-Desktop-Features": APP_FEATURES,
			},
		],
		[
			"an empty version",
			{ "X-Cap-Desktop-Version": " ", "X-Cap-Desktop-Features": APP_FEATURES },
		],
	])("does not stop for %s", async (_, headers) => {
		expect((await read(headers)).stops).toBe(false);
	});

	it("treats a missing client as not stopping", () => {
		expect(desktopStopsAtFreeLimit(undefined)).toBe(false);
	});
});
