import { existsSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { type Config, ConfigError, readConfig } from "./config";
import { creditLinkFor } from "./credit-link";
import {
	creditNotice,
	isCancelled,
	isCreditError,
	LocalError,
	type ToolError,
	toToolError,
} from "./errors";
import { asRecord, DEFAULT_CLIENT_TUNING, InfraClient } from "./http";
import { createRedactor } from "./redact";
import type { Tool, ToolCall } from "./tool";
import { createTools } from "./tools";
import { DEFAULT_UPLOAD_TUNING } from "./upload";
import { DEFAULT_WAIT_TUNING, type WaitTuning } from "./wait";

export const SAMPLE_NAME = "Cap Infra quickstart";
export const TEMPLATE_URL =
	"https://github.com/CapSoftware/Cap/tree/main/examples/infra-nextjs";
export const QUICKSTART_DOCS_PATH = "/docs/api/agent-quickstart";

const KEY_PAGE = "https://cap.so/dashboard/infra";

const QUICKSTART_USAGE =
	"npx -y @cap.so/infra-mcp quickstart [file or https URL] [--name <name>] [--json]";

export const QUICKSTART_HELP = `Upload a video to Cap Infra and get a player link back.

Usage
  npx -y @cap.so/infra-mcp quickstart [file or https URL] [options]

With no file or URL it uploads a short sample clip.

Options
  --name <name>  Name the video
  --json         Print one JSON object on stdout, for scripts and agents
  -h, --help     Show this help

Environment
  CAP_SECRET_KEY  Your app's secret key (csk_). Asked for when it is not set
                  and this runs in a terminal. Get one at ${KEY_PAGE}:
                  a test key to try it free, a live key for production.
  CAP_API_URL     Where the API is served. Defaults to https://cap.so.
`;

export type QuickstartIo = {
	env: Record<string, string | undefined>;
	out: (text: string) => void;
	err: (text: string) => void;
	askKey: (() => Promise<string>) | null;
	signal: AbortSignal;
	samplePath: string;
	wait?: Partial<WaitTuning>;
	now?: () => number;
};

export type QuickstartResult = {
	videoId: string;
	status: string;
	name: string;
	shareUrl: string | null;
	embedUrl: string | null;
	hlsUrl: string | null;
	mp4Url: string | null;
	posterUrl: string | null;
	width: number | null;
	height: number | null;
	embedHtml: string | null;
	readySeconds: number;
	deleteCommand: string;
	next: { docs: string; template: string; mcp: string };
};

export const defaultSamplePath = () =>
	fileURLToPath(new URL("../sample/cap-infra-sample.mp4", import.meta.url));

const text = (value: unknown) =>
	typeof value === "string" && value.length > 0 ? value : null;

const count = (value: unknown) =>
	typeof value === "number" && Number.isFinite(value) && value > 0
		? value
		: null;

const escapeAttribute = (value: string) =>
	value.replaceAll("&", "&amp;").replaceAll('"', "&quot;");

export function embedHtml(
	embedUrl: string,
	title: string,
	width: number | null,
	height: number | null,
) {
	const ratio = width && height ? `${width} / ${height}` : "16 / 9";
	return `<iframe src="${escapeAttribute(embedUrl)}" title="${escapeAttribute(title)}" style="width: 100%; aspect-ratio: ${ratio}; border: 0" allow="autoplay" allowfullscreen></iframe>`;
}

const isUrl = (value: string) => /^https?:\/\//i.test(value);

async function readKey(
	io: QuickstartIo,
	json: boolean,
): Promise<{ config: Config; prompted: boolean }> {
	const fromEnv = io.env.CAP_SECRET_KEY?.trim();
	if (fromEnv) return { config: readConfig(io.env), prompted: false };
	if (io.askKey === null || json) {
		throw new ConfigError(
			`CAP_SECRET_KEY is not set. Get a secret key at ${KEY_PAGE} (a test key to try it free, a live key for production), then run: CAP_SECRET_KEY=csk_... npx -y @cap.so/infra-mcp quickstart`,
		);
	}
	io.err(
		`Paste your Cap Infra secret key. Get one at ${KEY_PAGE}: a test key to try it free, a live key for production.\n`,
	);
	const key = await io.askKey();
	return {
		config: readConfig({ ...io.env, CAP_SECRET_KEY: key }),
		prompted: true,
	};
}

function toolCall(
	signal: AbortSignal,
	onProgress?: (done: number, total: number | undefined) => void,
): ToolCall {
	return {
		signal,
		wantsProgress: onProgress !== undefined,
		progress: (done, total) => onProgress?.(done, total),
		announce: () => {},
	};
}

type QuickstartFailure = {
	error: ToolError;
	videoId: string | null;
	creditUrl: string | null;
};

export async function runQuickstart(
	argv: string[],
	io: QuickstartIo,
): Promise<number> {
	const now = io.now ?? Date.now;
	const startedAt = now();
	let parsed: ReturnType<typeof parseQuickstartArgs>;
	try {
		parsed = parseQuickstartArgs(argv);
	} catch (error) {
		const message = error instanceof Error ? error.message : String(error);
		if (argv.includes("--json")) {
			reportFailure(
				{
					error: new LocalError("invalid_arguments", message, QUICKSTART_USAGE),
					videoId: null,
					creditUrl: null,
				},
				true,
				io,
				(line) => line,
			);
		} else {
			io.err(`${message}\n\n`);
			io.err(QUICKSTART_HELP);
		}
		return 2;
	}
	if (parsed.help) {
		io.out(QUICKSTART_HELP);
		return 0;
	}

	let config: Config;
	let keyPrompted = false;
	try {
		const read = await readKey(io, parsed.json);
		config = read.config;
		keyPrompted = read.prompted;
	} catch (error) {
		if (isCancelled(error)) {
			io.err("Stopped.\n");
			return 130;
		}
		if (!(error instanceof ConfigError)) throw error;
		reportFailure(
			{
				error: new LocalError(
					io.env.CAP_SECRET_KEY?.trim()
						? "invalid_config"
						: "missing_secret_key",
					error.message,
				),
				videoId: null,
				creditUrl: null,
			},
			parsed.json,
			io,
			(line) => line,
		);
		return 1;
	}

	const redact = createRedactor(config.secretKey);
	const say = (line: string) => {
		if (!parsed.json) io.err(redact(line));
	};
	const client = new InfraClient(config, DEFAULT_CLIENT_TUNING);
	const credit = creditLinkFor(config.consoleUrl, client);
	const tools = createTools({
		config,
		client,
		upload: DEFAULT_UPLOAD_TUNING,
		wait: { ...DEFAULT_WAIT_TUNING, ...io.wait },
		credit,
	});
	const byName = (name: string): Tool => {
		const found = tools.find((tool) => tool.name === name);
		if (!found) throw new Error(`Missing tool ${name}`);
		return found;
	};

	const source = parsed.source;
	let videoId: string | null = null;
	try {
		let name: string;
		let created: Record<string, unknown>;
		if (source !== null && isUrl(source)) {
			name = parsed.name ?? SAMPLE_NAME;
			say(`Importing ${source}\n`);
			created = asRecord(
				await byName("videos_import").run(
					{ url: source, name },
					toolCall(io.signal),
				),
			);
		} else {
			const path = source === null ? io.samplePath : resolve(source);
			if (source === null && !existsSync(path)) {
				throw new LocalError(
					"sample_missing",
					"The sample clip is missing from this install",
					"Pass a video file or an https link to one instead.",
				);
			}
			name = parsed.name ?? (source === null ? SAMPLE_NAME : "");
			say(
				source === null
					? "Uploading the sample clip\n"
					: `Uploading ${source}\n`,
			);
			let lastPercent = -1;
			created = asRecord(
				await byName("videos_upload").run(
					{ path, ...(name ? { name } : {}) },
					toolCall(io.signal, (done, total) => {
						if (!total) return;
						const percent = Math.floor((done / total) * 100);
						if (percent >= lastPercent + 25 || percent === 100) {
							lastPercent = percent;
							say(`  ${percent}%\n`);
						}
					}),
				),
			);
		}
		videoId = text(created.videoId);
		if (videoId === null) {
			throw new Error("Cap did not return a video id");
		}

		say("Processing\n");
		const waited = asRecord(
			await byName("videos_wait").run({ videoId }, toolCall(io.signal)),
		);
		const status = text(waited.status) ?? "unknown";
		if (status !== "ready") {
			const stillProcessing = waited.timedOut === true;
			throw new LocalError(
				stillProcessing ? "video_still_processing" : "video_not_ready",
				text(waited.errorReason) ??
					(stillProcessing
						? "The video is still processing"
						: `The video ended as ${status}`),
				stillProcessing
					? "Check it later with videos_get, or run the delete command to remove it."
					: null,
			);
		}

		const detail = asRecord(
			await byName("videos_get")
				.run({ videoId }, toolCall(io.signal))
				.catch(() => ({})),
		);
		const width = count(detail.width);
		const height = count(detail.height);
		const embedUrl = text(waited.embedUrl) ?? text(created.embedUrl);
		const result: QuickstartResult = {
			videoId,
			status,
			name: text(detail.name) ?? name,
			shareUrl: text(waited.shareUrl) ?? text(created.shareUrl),
			embedUrl,
			hlsUrl: text(waited.hlsUrl),
			mp4Url: text(waited.mp4Url),
			posterUrl: text(waited.posterUrl),
			width,
			height,
			embedHtml:
				embedUrl === null
					? null
					: embedHtml(embedUrl, text(detail.name) ?? name, width, height),
			readySeconds: Math.round((now() - startedAt) / 100) / 10,
			deleteCommand: `curl -X DELETE ${config.apiUrl}/api/developer/v1/videos/${encodeURIComponent(videoId)} -H "Authorization: Bearer $CAP_SECRET_KEY"`,
			next: {
				docs: `${config.apiUrl}${QUICKSTART_DOCS_PATH}`,
				template: TEMPLATE_URL,
				mcp: "npx -y @cap.so/infra-mcp",
			},
		};

		if (parsed.json) {
			io.out(`${redact(JSON.stringify(result))}\n`);
		} else {
			io.out(redact(formatResult(result, { keyPrompted })));
		}
		return 0;
	} catch (thrown) {
		const error = toToolError(thrown);
		const contextId = text(error.context.videoId);
		reportFailure(
			{
				error,
				videoId: contextId ?? videoId,
				creditUrl: isCreditError(error) ? await credit.resolve() : null,
			},
			parsed.json,
			io,
			redact,
		);
		return isCancelled(error) ? 130 : 1;
	}
}

function reportFailure(
	failure: QuickstartFailure,
	json: boolean,
	io: QuickstartIo,
	redact: (text: string) => string,
) {
	const { error, videoId, creditUrl } = failure;
	if (json) {
		io.out(
			`${redact(
				JSON.stringify({
					error: {
						code: error.code,
						message: error.message,
						...(error.hint ? { hint: error.hint } : {}),
					},
					...(videoId ? { videoId } : {}),
					...(creditUrl ? { addCreditAt: creditUrl } : {}),
				}),
			)}\n`,
		);
		return;
	}
	const lines = [
		isCancelled(error) ? "Stopped." : `Failed: ${error.message}`,
		...(error.hint && !isCancelled(error) ? [error.hint] : []),
		...(creditUrl ? [creditNotice(creditUrl)] : []),
		...(videoId ? [`Video id: ${videoId}`] : []),
	];
	io.err(redact(`${lines.join("\n")}\n`));
}

export function formatResult(
	result: QuickstartResult,
	options: { keyPrompted?: boolean } = {},
) {
	const rows: [string, string | null][] = [
		["Watch", result.shareUrl],
		["Embed", result.embedHtml],
		["HLS", result.hlsUrl],
		["MP4", result.mp4Url],
		["Poster", result.posterUrl],
		["Video id", result.videoId],
		["Delete", result.deleteCommand],
		[
			"",
			options.keyPrompted
				? "Set CAP_SECRET_KEY to the key you pasted before running it."
				: null,
		],
	];
	return [
		`Ready in ${result.readySeconds} s`,
		"",
		...rows
			.filter((row): row is [string, string] => row[1] !== null)
			.map(([label, value]) => `${label.padEnd(9)} ${value}`),
		"",
		"Next",
		`  Starter app   ${result.next.template}`,
		`  Agent guide   ${result.next.docs}`,
		`  MCP server    ${result.next.mcp}`,
		"",
	].join("\n");
}

export function parseQuickstartArgs(argv: string[]) {
	const { values, positionals } = parseArgs({
		args: argv,
		allowPositionals: true,
		options: {
			name: { type: "string" },
			json: { type: "boolean", default: false },
			help: { type: "boolean", short: "h", default: false },
		},
	});
	if (positionals.length > 1) {
		throw new Error("Pass one file or URL at a time.");
	}
	return {
		source: positionals[0] ?? null,
		name: values.name,
		json: values.json === true,
		help: values.help === true,
	};
}

export function promptHidden(
	stdin: NodeJS.ReadStream,
	stderr: NodeJS.WriteStream,
): Promise<string> {
	stderr.write("Secret key: ");
	stdin.setRawMode(true);
	stdin.setEncoding("utf8");
	stdin.resume();
	return new Promise((done, fail) => {
		let value = "";
		const finish = () => {
			stdin.off("data", onData);
			stdin.setRawMode(false);
			stdin.pause();
			stderr.write("\n");
		};
		const onData = (chunk: string) => {
			for (const char of chunk) {
				if (char === "\r" || char === "\n") {
					finish();
					done(value);
					return;
				}
				if (char === "\u0003" || char === "\u0004") {
					finish();
					fail(new LocalError("cancelled", "Stopped"));
					return;
				}
				if (char === "\u007f" || char === "\b") {
					value = value.slice(0, -1);
				} else if (char >= " ") {
					value += char;
				}
			}
		};
		stdin.on("data", onData);
	});
}
