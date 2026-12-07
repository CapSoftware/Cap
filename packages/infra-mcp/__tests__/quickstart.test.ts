import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
	defaultSamplePath,
	type QuickstartIo,
	runQuickstart,
} from "../src/quickstart";
import { expectNoSecrets } from "./harness";
import { type StubApi, startStubApi } from "./stub-api";

const BIN = fileURLToPath(new URL("../dist/bin.js", import.meta.url));
const SAMPLE = defaultSamplePath();

let stub: StubApi;

beforeEach(async () => {
	stub = await startStubApi();
});

afterEach(async () => {
	await stub.close();
});

function io(overrides: Partial<QuickstartIo> = {}) {
	const out: string[] = [];
	const err: string[] = [];
	return {
		out,
		err,
		io: {
			env: { CAP_SECRET_KEY: stub.secretKey, CAP_API_URL: stub.url },
			out: (text: string) => out.push(text),
			err: (text: string) => err.push(text),
			askKey: null,
			signal: new AbortController().signal,
			samplePath: SAMPLE,
			wait: { pollIntervalMs: 20, maxPollIntervalMs: 40, outputGraceMs: 400 },
			...overrides,
		} satisfies QuickstartIo,
	};
}

describe("quickstart", () => {
	it("uploads the sample clip and prints its player links", async () => {
		const run = io();
		const code = await runQuickstart([], run.io);
		expect(code).toBe(0);
		const printed = run.out.join("");
		const [video] = [...stub.videos.values()];
		expect(video?.name).toBe("Cap Infra quickstart");
		expect(video?.status).toBe("ready");
		expect(printed).toContain(`Watch     ${stub.url}/dev/${video?.playbackId}`);
		expect(printed).toContain(
			`<iframe src="${stub.url}/dev/${video?.playbackId}/embed" title="Cap Infra quickstart" style="width: 100%; aspect-ratio: 1920 / 1080; border: 0"`,
		);
		expect(printed).toContain("master.m3u8");
		expect(printed).toContain(
			`curl -X DELETE ${stub.url}/api/developer/v1/videos/${video?.id} -H "Authorization: Bearer $CAP_SECRET_KEY"`,
		);
		expect(run.err.join("")).toContain("Uploading the sample clip");
		expectNoSecrets(stub, [...run.out, ...run.err]);
	});

	it("prints one JSON object and nothing on stderr with --json", async () => {
		const run = io();
		const code = await runQuickstart(["--json", "--name", "Demo"], run.io);
		expect(code).toBe(0);
		expect(run.err).toEqual([]);
		expect(run.out).toHaveLength(1);
		const result = JSON.parse(run.out[0] ?? "");
		expect(result).toMatchObject({
			status: "ready",
			name: "Demo",
			width: 1920,
			height: 1080,
		});
		expect(result.shareUrl).toMatch(/\/dev\//);
		expect(result.embedHtml).toContain(result.embedUrl);
		expect(result.next.template).toMatch(/examples\/infra-nextjs$/);
		expectNoSecrets(stub, run.out);
	});

	it("asks for the key in a terminal when it is not set", async () => {
		const run = io({ askKey: async () => stub.secretKey });
		run.io.env = { CAP_API_URL: stub.url };
		expect(await runQuickstart([], run.io)).toBe(0);
		expect(run.err.join("")).toContain("a test key to try it free");
		expect(run.out.join("")).toContain("Watch     ");
		expect(run.out.join("")).toContain(
			"Set CAP_SECRET_KEY to the key you pasted before running it.",
		);
		expectNoSecrets(stub, [...run.out, ...run.err]);
	});

	it("says where to get a key when none is set and it cannot ask", async () => {
		const run = io();
		run.io.env = { CAP_API_URL: stub.url };
		expect(await runQuickstart([], run.io)).toBe(1);
		expect(run.err.join("")).toMatch(
			/^Failed: CAP_SECRET_KEY is not set\. Get a secret key at https:\/\/cap\.so\/dashboard\/infra/,
		);
		expect(stub.requests).toHaveLength(0);
	});

	it("answers in JSON and never prompts when --json has no key", async () => {
		let asked = false;
		const run = io({
			askKey: async () => {
				asked = true;
				return stub.secretKey;
			},
		});
		run.io.env = { CAP_API_URL: stub.url };
		expect(await runQuickstart(["--json"], run.io)).toBe(1);
		expect(asked).toBe(false);
		expect(run.err).toEqual([]);
		expect(JSON.parse(run.out.join("")).error.code).toBe("missing_secret_key");
	});

	it("answers in JSON when the arguments are wrong", async () => {
		const run = io();
		expect(await runQuickstart(["--json", "a.mp4", "b.mp4"], run.io)).toBe(2);
		expect(run.err).toEqual([]);
		expect(JSON.parse(run.out.join("")).error).toMatchObject({
			code: "invalid_arguments",
			message: "Pass one file or URL at a time.",
		});
	});

	it("reports a video that fails to process as an error object", async () => {
		stub.state.videoOutcome = "errored";
		const run = io();
		expect(await runQuickstart(["--json"], run.io)).toBe(1);
		expect(run.err).toEqual([]);
		const result = JSON.parse(run.out.join(""));
		expect(result.error.code).toBe("video_not_ready");
		expect(result.videoId).toBe([...stub.videos.values()][0]?.id);
	});

	it("sends a link to the import endpoint instead of uploading", async () => {
		const run = io();
		await runQuickstart(["https://media.example.com/clip.mp4"], run.io);
		const [imported] = stub.calls("POST", "/api/developer/v1/videos");
		expect(imported?.body).toEqual({
			url: "https://media.example.com/clip.mp4",
			name: "Cap Infra quickstart",
		});
		expect(stub.calls("POST", "/api/developer/v1/uploads")).toHaveLength(0);
	});

	it("points at the app's billing page when it is out of credit", async () => {
		stub.state.credit = "insufficient_credits";
		const run = io();
		expect(await runQuickstart(["--json"], run.io)).toBe(1);
		const result = JSON.parse(run.out.join(""));
		expect(result.error.code).toBe("insufficient_credits");
		expect(result.addCreditAt).toBe(
			`${stub.url}/dashboard/infra/app_stub/billing`,
		);
	});

	it("refuses two sources", async () => {
		const run = io();
		expect(await runQuickstart(["a.mp4", "b.mp4"], run.io)).toBe(2);
		expect(run.err.join("")).toContain("Pass one file or URL at a time.");
	});
});

describe("the built bin", () => {
	it("runs the quickstart and leaves the MCP server as the default", async () => {
		const result = await new Promise<{ code: number | null; stdout: string }>(
			(resolve) => {
				const child = spawn(process.execPath, [BIN, "quickstart", "--help"], {
					env: { PATH: process.env.PATH ?? "" },
					stdio: ["ignore", "pipe", "pipe"],
				});
				let stdout = "";
				child.stdout.on("data", (chunk) => {
					stdout += chunk;
				});
				child.on("close", (code) => resolve({ code, stdout }));
			},
		);
		expect(result.code).toBe(0);
		expect(result.stdout).toContain(
			"npx -y @cap.so/infra-mcp quickstart [file or https URL]",
		);
	});
});
