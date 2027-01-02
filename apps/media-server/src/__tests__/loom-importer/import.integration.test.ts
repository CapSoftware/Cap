import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import {
	cp,
	mkdir,
	mkdtemp,
	readdir,
	readFile,
	rename,
	rm,
	watch,
	writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setImmediate as yieldToEventLoop } from "node:timers/promises";
import { spawnSync } from "bun";
import { createJob, generateJobId, getJob } from "../../lib/job-manager";
import { getActiveSubprocessCount } from "../../lib/subprocess";
import { ensureInstanceDir } from "../../lib/temp-files";
import { Semaphore } from "../../loom-importer/fetch";
import {
	type ImporterSettings,
	type ImportRequest,
	runLoomImport,
} from "../../loom-importer/job";
import { selectHlsTracks } from "../../loom-importer/streaming";
import {
	readFilm,
	TRIMMED,
	trimFilm,
	VISIBLE,
	writeFilm,
} from "../lib/trimmed-source";

const SIGNATURE = "Policy=signed&Signature=s&Key-Pair-Id=k";
const LOOM_ID = "0123456789abcdef0123456789abcdef";
const LOOM_RESOURCE = `id/${LOOM_ID}/rev/${LOOM_ID}/resource/hls`;

function ffmpeg(args: string[], cwd: string) {
	const result = spawnSync({
		cmd: ["ffmpeg", "-hide_banner", "-loglevel", "error", "-y", ...args],
		cwd,
		stderr: "pipe",
	});
	if (result.exitCode !== 0)
		throw new Error(result.stderr.toString().slice(-2000));
}

async function ffmpegAsync(args: string[], cwd: string) {
	const proc = Bun.spawn({
		cmd: ["ffmpeg", "-hide_banner", "-loglevel", "error", "-y", ...args],
		cwd,
		stderr: "pipe",
	});
	const [stderr, exitCode] = await Promise.all([
		new Response(proc.stderr).text(),
		proc.exited,
	]);
	if (exitCode !== 0) throw new Error(stderr.slice(-2000));
}

function probe(path: string) {
	const result = spawnSync({
		cmd: [
			"ffprobe",
			"-v",
			"error",
			"-show_entries",
			"stream=codec_type,codec_name,width,start_time:format=duration",
			"-of",
			"json",
			path,
		],
		stderr: "pipe",
	});
	if (result.exitCode !== 0) throw new Error(result.stderr.toString());
	return JSON.parse(result.stdout.toString()) as {
		streams: Array<{
			codec_type: string;
			codec_name: string;
			width?: number;
			start_time: string;
		}>;
		format: { duration: string };
	};
}

function streamStart(output: ReturnType<typeof probe>, type: string) {
	return Number(
		output.streams.find((stream) => stream.codec_type === type)?.start_time,
	);
}

async function waitForPreviewGif(
	tempDir: string,
	existing: Set<string>,
	signal: AbortSignal,
) {
	const watcherController = new AbortController();
	const changes = watch(tempDir, {
		signal: AbortSignal.any([signal, watcherController.signal]),
	})[Symbol.asyncIterator]();
	let change = changes.next();
	try {
		for (;;) {
			const filename = (await readdir(tempDir)).find(
				(name) => name.endsWith(".gif") && !existing.has(name),
			);
			if (filename) return join(tempDir, filename);
			await change;
			change = changes.next();
		}
	} finally {
		watcherController.abort();
		await change.catch(() => {});
		await changes.return?.();
	}
}

describe("runLoomImport", () => {
	let root: string;
	let server: ReturnType<typeof Bun.serve>;
	let base: string;
	const uploads = new Map<string, Uint8Array>();
	const webhooks: Array<Record<string, unknown>> = [];
	const terminalWorkDirs = new Map<string, string[][]>();
	const sourceRequests: string[] = [];

	beforeAll(async () => {
		root = await mkdtemp(join(tmpdir(), "loom-importer-test-"));
		const hls = join(root, "hls");
		const dash = join(root, "dash");
		await mkdir(hls);
		await mkdir(dash);
		ffmpeg(
			[
				"-f",
				"lavfi",
				"-i",
				"testsrc2=size=320x240:rate=30",
				"-itsoffset",
				"0.25",
				"-f",
				"lavfi",
				"-i",
				"sine=frequency=440:sample_rate=48000",
				"-t",
				"9",
				"-map",
				"0:v",
				"-map",
				"0:v",
				"-map",
				"1:a",
				"-c:v",
				"libx264",
				"-preset",
				"ultrafast",
				"-g",
				"30",
				"-s:v:1",
				"160x120",
				"-b:v:0",
				"600k",
				"-b:v:1",
				"150k",
				"-c:a",
				"aac",
				"-f",
				"hls",
				"-hls_time",
				"2",
				"-hls_playlist_type",
				"vod",
				"-master_pl_name",
				"master.m3u8",
				"-var_stream_map",
				"v:0,agroup:aud v:1,agroup:aud a:0,agroup:aud,default:yes",
				"-hls_segment_filename",
				"stream%v-%03d.ts",
				"stream%v.m3u8",
			],
			hls,
		);
		ffmpeg(
			[
				"-f",
				"lavfi",
				"-i",
				"testsrc2=size=320x240:rate=30",
				"-f",
				"lavfi",
				"-i",
				"sine=frequency=440:sample_rate=48000",
				"-t",
				"9",
				"-c:v",
				"libvpx-vp9",
				"-deadline",
				"realtime",
				"-cpu-used",
				"8",
				"-b:v",
				"300k",
				"-g",
				"60",
				"-c:a",
				"libopus",
				"-f",
				"dash",
				"-seg_duration",
				"2",
				"-use_template",
				"1",
				"-use_timeline",
				"1",
				"-dash_segment_type",
				"webm",
				"manifest.mpd",
			],
			dash,
		);
		const manifest = await readFile(join(dash, "manifest.mpd"), "utf8");
		await writeFile(
			join(dash, "manifest-zero.mpd"),
			manifest.replaceAll(
				"</SegmentTimeline>",
				'<S d="0" /></SegmentTimeline>',
			),
		);
		const highLevel = join(root, "hls-high-level");
		await mkdir(highLevel);
		ffmpeg(
			[
				"-f",
				"lavfi",
				"-i",
				"testsrc2=size=320x240:rate=30",
				"-f",
				"lavfi",
				"-i",
				"sine=frequency=440:sample_rate=48000",
				"-t",
				"4",
				"-c:v",
				"libx264",
				"-preset",
				"ultrafast",
				"-profile:v",
				"baseline",
				"-level:v",
				"6.1",
				"-g",
				"30",
				"-c:a",
				"aac",
				"-f",
				"hls",
				"-hls_time",
				"2",
				"-hls_playlist_type",
				"vod",
				"-master_pl_name",
				"master.m3u8",
				"-var_stream_map",
				"v:0,a:0",
				"-hls_segment_filename",
				"stream%v-%03d.ts",
				"stream%v.m3u8",
			],
			highLevel,
		);
		const emptyPlaylist = [
			"#EXTM3U",
			"#EXT-X-VERSION:3",
			"#EXT-X-TARGETDURATION:0",
			"#EXT-X-MEDIA-SEQUENCE:0",
			"#EXT-X-PLAYLIST-TYPE:VOD",
			"",
			"#EXT-X-ENDLIST",
		].join("\n");
		await cp(hls, join(root, "hls-empty-audio"), { recursive: true });
		await writeFile(
			join(root, "hls-empty-audio", "stream2.m3u8"),
			emptyPlaylist,
		);
		await cp(hls, join(root, "hls-empty"), { recursive: true });
		for (const playlist of ["stream0.m3u8", "stream1.m3u8", "stream2.m3u8"])
			await writeFile(join(root, "hls-empty", playlist), emptyPlaylist);
		await cp(hls, join(root, "hls-torn-aac"), { recursive: true });
		const tornSegment = join(root, "hls-torn-aac", "stream2-001.ts");
		const segmentBytes = await readFile(tornSegment);
		await writeFile(
			tornSegment,
			segmentBytes.subarray(0, segmentBytes.byteLength - 3 * 188 + 100),
		);
		const dashAudio = join(root, "dash-audio");
		await mkdir(dashAudio);
		ffmpeg(
			[
				"-f",
				"lavfi",
				"-i",
				"sine=frequency=550:sample_rate=48000",
				"-t",
				"6",
				"-c:a",
				"libopus",
				"-f",
				"dash",
				"-seg_duration",
				"2",
				"-use_template",
				"1",
				"-use_timeline",
				"1",
				"-dash_segment_type",
				"webm",
				"manifest.mpd",
			],
			dashAudio,
		);
		const dashAudioManifest = await readFile(
			join(dashAudio, "manifest.mpd"),
			"utf8",
		);
		await writeFile(
			join(dashAudio, "manifest.mpd"),
			dashAudioManifest.replace(
				/mediaPresentationDuration="[^"]*"/,
				'mediaPresentationDuration="PT0.000S"',
			),
		);
		await cp(hls, join(root, "hls-gap"), { recursive: true });
		await rm(join(root, "hls-gap", "stream2-002.ts"));
		await cp(hls, join(root, "hls-new-track-id"), { recursive: true });
		await mkdir(join(root, "hls-other-track-id"));
		for (const segment of [0, 1, 2, 3, 4].map((n) => `stream2-00${n}.ts`))
			ffmpeg(
				[
					"-copyts",
					"-i",
					join(hls, segment),
					"-c",
					"copy",
					"-muxdelay",
					"0",
					"-muxpreload",
					"0",
					"-mpegts_start_pid",
					"0x101",
					segment,
				],
				join(root, "hls-other-track-id"),
			);
		for (const segment of ["stream2-003.ts", "stream2-004.ts"])
			await cp(
				join(root, "hls-other-track-id", segment),
				join(root, "hls-new-track-id", segment),
			);
		const joined = join(root, "hls-joined");
		await cp(hls, joined, { recursive: true });
		for (const variant of [0, 1, 2]) {
			const playlist = join(joined, `stream${variant}.m3u8`);
			const source = await readFile(playlist, "utf8");
			for (const [segment] of source.matchAll(/^stream.*\.ts$/gm))
				await cp(
					join(root, variant === 2 ? "hls-other-track-id" : "hls", segment),
					join(joined, `second-${segment}`),
				);
			const entries = source.slice(
				source.indexOf("#EXTINF"),
				source.indexOf("#EXT-X-ENDLIST"),
			);
			await writeFile(
				playlist,
				source.replace(
					"#EXT-X-ENDLIST",
					`#EXT-X-DISCONTINUITY\n${entries.replace(/^stream/gm, "second-stream")}#EXT-X-ENDLIST`,
				),
			);
		}
		await cp(hls, join(root, "hls-long-segment"), { recursive: true });
		ffmpeg(
			[
				"-f",
				"lavfi",
				"-i",
				"sine=frequency=440:sample_rate=48000",
				"-t",
				"30",
				"-c:a",
				"aac",
				"-output_ts_offset",
				"8",
				"-f",
				"mpegts",
				"stream2-004.ts",
			],
			join(root, "hls-long-segment"),
		);
		ffmpeg(
			[
				"-t",
				"9",
				"-f",
				"lavfi",
				"-i",
				"testsrc2=size=320x240:rate=30",
				"-t",
				"30",
				"-f",
				"lavfi",
				"-i",
				"sine=frequency=440:sample_rate=48000",
				"-c:v",
				"libx264",
				"-preset",
				"ultrafast",
				"-c:a",
				"aac",
				"single.mp4",
			],
			root,
		);
		await mkdir(join(root, "hls-gap-in-time"));
		for (const variant of ["master", "stream0", "stream1", "stream2"])
			await cp(
				join(hls, `${variant}.m3u8`),
				join(root, "hls-gap-in-time", `${variant}.m3u8`),
			);
		for (const variant of [0, 2])
			for (const segment of [0, 1, 2, 3, 4].map(
				(index) => `stream${variant}-00${index}.ts`,
			))
				ffmpeg(
					[
						"-copyts",
						"-i",
						join(hls, segment),
						"-c",
						"copy",
						"-output_ts_offset",
						segment.endsWith("4.ts") ? "9" : "0",
						"-f",
						"mpegts",
						segment,
					],
					join(root, "hls-gap-in-time"),
				);
		await cp(join(root, "hls-gap-in-time"), join(root, "hls-gap-and-tail"), {
			recursive: true,
		});
		for (const variant of [0, 1, 2]) {
			const playlist = join(root, "hls-gap-and-tail", `stream${variant}.m3u8`);
			await writeFile(
				playlist,
				(await readFile(playlist, "utf8")).replace(
					"#EXT-X-ENDLIST",
					`#EXTINF:12.000000,\nstream${variant}-never-written.ts\n#EXT-X-ENDLIST`,
				),
			);
		}
		await cp(hls, join(root, "hls-clock-jump"), { recursive: true });
		for (const variant of [0, 2])
			for (const segment of [3, 4].map(
				(index) => `stream${variant}-00${index}.ts`,
			))
				ffmpeg(
					[
						"-copyts",
						"-i",
						join(hls, segment),
						"-c",
						"copy",
						"-output_ts_offset",
						"300",
						"-f",
						"mpegts",
						segment,
					],
					join(root, "hls-clock-jump"),
				);
		await cp(hls, join(root, "hls-swapped-lengths"), { recursive: true });
		for (const variant of [0, 1, 2]) {
			const playlist = join(
				root,
				"hls-swapped-lengths",
				`stream${variant}.m3u8`,
			);
			const lines = (await readFile(playlist, "utf8")).split("\n");
			const listed = lines.flatMap((line, index) =>
				line.startsWith("#EXTINF:") ? [index] : [],
			);
			const [last, previous] = [listed.at(-1) ?? 0, listed.at(-2) ?? 0];
			const seconds = (index: number) =>
				Number(lines[index]?.slice("#EXTINF:".length).split(",")[0]);
			const total = seconds(previous) + seconds(last);
			lines[previous] = "#EXTINF:0.100000,";
			lines[last] = `#EXTINF:${(total - 0.1).toFixed(6)},`;
			await writeFile(playlist, lines.join("\n"));
		}
		await cp(hls, join(root, "hls-holes"), { recursive: true });
		await rm(join(root, "hls-holes", "stream2-001.ts"));
		await rm(join(root, "hls-holes", "stream2-003.ts"));
		await cp(hls, join(root, "hls-tail"), { recursive: true });
		for (const variant of [0, 1, 2]) {
			const playlist = join(root, "hls-tail", `stream${variant}.m3u8`);
			await writeFile(
				playlist,
				(await readFile(playlist, "utf8")).replace(
					"#EXT-X-ENDLIST",
					[
						"#EXTINF:2.000000,",
						`stream${variant}-never-written-0.ts`,
						"#EXTINF:2.000000,",
						`stream${variant}-never-written-1.ts`,
						"#EXT-X-ENDLIST",
					].join("\n"),
				),
			);
		}
		await cp(join(root, "hls-tail"), join(root, "hls-tail-past-504"), {
			recursive: true,
		});
		await cp(join(root, "hls-tail"), join(root, "hls-tail-resumes"), {
			recursive: true,
		});
		for (const variant of [0, 1, 2]) {
			for (const index of [0, 1])
				await writeFile(
					join(
						root,
						"hls-tail-past-504",
						`stream${variant}-never-written-${index}.ts.504`,
					),
					"",
				);
			const playlist = join(root, "hls-tail-resumes", `stream${variant}.m3u8`);
			await writeFile(
				playlist,
				(await readFile(playlist, "utf8")).replace(
					"#EXT-X-ENDLIST",
					`#EXTINF:2.000000,\nstream${variant}-000.ts\n#EXT-X-ENDLIST`,
				),
			);
		}
		await cp(hls, join(root, "hls-tail-504"), { recursive: true });
		await rename(
			join(root, "hls-tail-504", "stream2-004.ts"),
			join(root, "hls-tail-504", "stream2-004.ts.504"),
		);
		await cp(hls, join(root, "hls-504-holes"), { recursive: true });
		for (const segment of ["stream2-001.ts", "stream2-003.ts"])
			await rename(
				join(root, "hls-504-holes", segment),
				join(root, "hls-504-holes", `${segment}.504`),
			);
		const audioOnly = join(root, "hls-audio");
		await mkdir(audioOnly);
		ffmpeg(
			[
				"-f",
				"lavfi",
				"-i",
				"sine=frequency=440:sample_rate=48000",
				"-t",
				"7",
				"-c:a",
				"aac",
				"-f",
				"hls",
				"-hls_time",
				"2",
				"-hls_playlist_type",
				"vod",
				"-hls_segment_filename",
				"audio-%03d.ts",
				"audio.m3u8",
			],
			audioOnly,
		);
		const audioPlaylist = await readFile(join(audioOnly, "audio.m3u8"), "utf8");
		await writeFile(
			join(audioOnly, "video.m3u8"),
			audioPlaylist.replaceAll("audio-", "video-"),
		);
		for (const entry of await readdir(audioOnly))
			if (entry.startsWith("audio-"))
				await writeFile(join(audioOnly, entry.replace("audio-", "video-")), "");
		await writeFile(
			join(audioOnly, "master.m3u8"),
			[
				"#EXTM3U",
				"#EXT-X-VERSION:3",
				'#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="audio",NAME="audio",DEFAULT="YES",URI="audio.m3u8"',
				'#EXT-X-STREAM-INF:BANDWIDTH=1500000,RESOLUTION=NaNx720,AUDIO="audio"',
				"video.m3u8",
			].join("\n"),
		);
		await cp(audioOnly, join(root, "hls-audio-gap"), { recursive: true });
		await rm(join(root, "hls-audio-gap", "audio-001.ts"));
		await cp(audioOnly, join(root, "hls-empty-video"), { recursive: true });
		await writeFile(join(root, "hls-empty-video", "video.m3u8"), emptyPlaylist);
		await cp(hls, join(root, "hls-empty-top"), { recursive: true });
		const variants = selectHlsTracks(
			await readFile(join(hls, "master.m3u8"), "utf8"),
		);
		if (!variants) throw new Error("The HLS fixture has no variants");
		await writeFile(join(root, "hls-empty-top", variants.video), emptyPlaylist);
		const lateVideo = join(root, "hls-late-video");
		await mkdir(lateVideo);
		for (const [name, args] of [
			[
				"audio",
				[
					"-f",
					"lavfi",
					"-i",
					"sine=frequency=440:sample_rate=48000",
					"-t",
					"10",
					"-c:a",
					"aac",
				],
			],
			[
				"video",
				[
					"-f",
					"lavfi",
					"-i",
					"testsrc2=size=320x240:rate=30",
					"-t",
					"4",
					"-c:v",
					"libx264",
					"-preset",
					"ultrafast",
					"-g",
					"30",
					"-output_ts_offset",
					"6",
				],
			],
		] as const) {
			ffmpeg(
				[
					...args,
					"-f",
					"hls",
					"-hls_time",
					"2",
					"-hls_playlist_type",
					"vod",
					"-hls_segment_filename",
					`${name}-%03d.ts`,
					`${name}.m3u8`,
				],
				lateVideo,
			);
		}
		await writeFile(
			join(lateVideo, "master.m3u8"),
			[
				"#EXTM3U",
				"#EXT-X-VERSION:3",
				'#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="audio",NAME="audio",DEFAULT="YES",URI="audio.m3u8"',
				'#EXT-X-STREAM-INF:BANDWIDTH=1500000,RESOLUTION=320x240,AUDIO="audio"',
				"video.m3u8",
			].join("\n"),
		);
		const lostSource = join(root, "loom-lost-source");
		await mkdir(lostSource);
		for (const [name, args] of [
			[
				"video-bitrate4000",
				["-f", "lavfi", "-i", "testsrc2=size=320x240:rate=30", "-an"],
			],
			[
				"video-bitrate2000",
				["-f", "lavfi", "-i", "testsrc2=size=160x120:rate=30", "-an"],
			],
			[
				"audio",
				["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000", "-vn"],
			],
		] as const) {
			ffmpeg(
				[
					...args,
					"-t",
					"10",
					...(name === "audio"
						? ["-c:a", "aac"]
						: ["-c:v", "libx264", "-preset", "ultrafast", "-g", "30"]),
					"-f",
					"hls",
					"-hls_time",
					"4",
					"-hls_playlist_type",
					"vod",
					"-hls_segment_filename",
					`${LOOM_ID}-${name}-%d.ts`,
					`${name}.m3u8`,
				],
				lostSource,
			);
		}
		const lostHls = join(root, "loom-lost", LOOM_RESOURCE);
		await mkdir(lostHls, { recursive: true });
		for (const entry of await readdir(lostSource))
			if (entry.endsWith(".ts"))
				await cp(join(lostSource, entry), join(lostHls, entry));
		await writeFile(
			join(lostHls, "playlist.m3u8"),
			[
				"#EXTM3U",
				"#EXT-X-VERSION:3",
				"#EXT-X-STREAM-INF:BANDWIDTH=2000000,RESOLUTION=160x120",
				"mediaplaylist-video-bitrate2000.m3u8",
				"#EXT-X-STREAM-INF:BANDWIDTH=4000000,RESOLUTION=320x240",
				"mediaplaylist-video-bitrate4000.m3u8",
			].join("\n"),
		);
		for (const [copy, removed] of [
			["loom-lost-hole", `${LOOM_ID}-video-bitrate4000-1.ts`],
			["loom-lost-audio", `${LOOM_ID}-audio-1.ts`],
			["loom-lost-audio-hole", `${LOOM_ID}-audio-1.ts`],
		] as const) {
			const target = join(root, copy, LOOM_RESOURCE);
			await cp(lostHls, target, { recursive: true });
			await rm(join(target, removed));
		}
		await rm(
			join(root, "loom-lost-audio", LOOM_RESOURCE, `${LOOM_ID}-audio-2.ts`),
		);
		ffmpeg(
			[
				"-f",
				"lavfi",
				"-i",
				"sine=frequency=330:sample_rate=48000",
				"-t",
				"5",
				"-c:a",
				"libopus",
				"opus-only.webm",
			],
			root,
		);
		server = Bun.serve({
			port: 0,
			hostname: "127.0.0.1",
			async fetch(request) {
				const url = new URL(request.url);
				if (url.pathname.startsWith("/open/")) {
					const file = Bun.file(join(root, url.pathname.slice(6)));
					return (await file.exists())
						? new Response(file)
						: new Response("missing", { status: 404 });
				}
				if (url.pathname.startsWith("/media/")) {
					sourceRequests.push(url.pathname);
					if (url.searchParams.get("Signature") !== "s")
						return new Response("missing signature", { status: 403 });
					const path = join(root, url.pathname.slice(7));
					const file = Bun.file(path);
					if (await file.exists()) return new Response(file);
					if (await Bun.file(`${path}.504`).exists())
						return new Response("gateway timeout", { status: 504 });
					return new Response("missing", { status: 404 });
				}
				if (url.pathname.startsWith("/put/") && request.method === "PUT") {
					uploads.set(
						url.pathname.slice(5),
						new Uint8Array(await request.arrayBuffer()),
					);
					return new Response(null, {
						status: 200,
						headers: { ETag: '"etag"' },
					});
				}
				if (url.pathname === "/webhook") {
					const payload = (await request.json()) as Record<string, unknown>;
					webhooks.push(payload);
					const { phase, videoId } = payload;
					if (
						typeof videoId === "string" &&
						(phase === "complete" || phase === "error" || phase === "cancelled")
					) {
						const entries = await readdir(join(root, "work"));
						const deliveries = terminalWorkDirs.get(videoId) ?? [];
						deliveries.push(
							entries.filter((entry) => entry.startsWith(`${videoId}-`)),
						);
						terminalWorkDirs.set(videoId, deliveries);
						if (
							videoId === "staging-before-complete" &&
							deliveries.length === 1
						)
							return new Response("Retry this webhook", { status: 503 });
					}
					return Response.json({ success: true });
				}
				return new Response("not found", { status: 404 });
			},
		});
		base = `http://127.0.0.1:${server.port}`;
	}, 120_000);

	afterAll(async () => {
		server?.stop(true);
		if (root) await rm(root, { recursive: true, force: true });
	});

	const settings = (): ImporterSettings => ({
		workRoot: join(root, "work"),
		allowedHosts: ["127.0.0.1"],
		globalSemaphore: new Semaphore(64),
		jobConnections: 8,
		rangedConnections: 4,
		segmentAttempts: 2,
		segmentTimeoutMs: 10_000,
		remuxTimeoutMs: 60_000,
		terminalWebhookAttempts: 2,
		minFreeBytes: 1,
	});

	const request = (
		videoId: string,
		videoUrl: string,
		extra: Partial<ImportRequest> = {},
	): ImportRequest => ({
		videoId,
		userId: "user",
		videoUrl,
		outputPresignedUrl: `${base}/put/${videoId}/result.mp4`,
		thumbnailPresignedUrl: `${base}/put/${videoId}/thumbnail.jpg`,
		previewGifPresignedUrl: `${base}/put/${videoId}/preview.gif`,
		webhookUrl: `${base}/webhook`,
		...extra,
	});

	async function run(
		input: ImportRequest,
		signal = new AbortController().signal,
	) {
		const job = createJob(
			generateJobId(),
			input.videoId,
			input.userId,
			input.webhookUrl,
		);
		await runLoomImport(job, input, settings(), new Semaphore(8), signal);
		return getJob(job.jobId);
	}

	test("imports the best HLS variant as a playable MP4 with unchanged timing", async () => {
		const job = await run(
			request("hls-video", `${base}/media/hls/master.m3u8?${SIGNATURE}`),
		);
		expect(job?.phase).toBe("complete");
		expect(job?.deferredSourceKey).toBeUndefined();
		expect(job?.metadata).toMatchObject({
			width: 320,
			height: 240,
			fps: 30,
			videoCodec: "h264",
			audioCodec: "aac",
		});
		const uploaded = uploads.get("hls-video/result.mp4");
		expect(uploaded?.byteLength).toBeGreaterThan(10_000);
		expect(uploads.get("hls-video/thumbnail.jpg")?.byteLength).toBeGreaterThan(
			0,
		);
		expect(uploads.get("hls-video/preview.gif")?.byteLength).toBeGreaterThan(0);
		const imported = join(root, "imported.mp4");
		await writeFile(imported, uploaded ?? new Uint8Array());
		const reference = join(root, "reference.mp4");
		await ffmpegAsync(
			[
				"-protocol_whitelist",
				"file,http,tcp",
				"-i",
				`${base}/open/hls/master.m3u8`,
				"-map",
				"0:v:0",
				"-map",
				"0:a:0",
				"-c",
				"copy",
				reference,
			],
			root,
		);
		const importedProbe = probe(imported);
		const referenceProbe = probe(reference);
		expect(
			importedProbe.streams.find((s) => s.codec_type === "video")?.width,
		).toBe(320);
		const offset = (output: ReturnType<typeof probe>) =>
			streamStart(output, "audio") - streamStart(output, "video");
		expect(offset(importedProbe)).toBeCloseTo(offset(referenceProbe), 3);
		expect(offset(importedProbe)).toBeCloseTo(0.25, 1);
		expect(Number(importedProbe.format.duration)).toBeCloseTo(
			Number(referenceProbe.format.duration),
			0,
		);
		expect(sourceRequests.some((path) => path.includes("stream1-"))).toBe(
			false,
		);
		const complete = webhooks.findLast(
			(payload) => payload.videoId === "hls-video",
		);
		expect(complete?.phase).toBe("complete");
		expect(complete?.metadata).toMatchObject({ width: 320, fps: 30 });
	}, 60_000);

	test("lowers an H.264 level phones refuse without changing the frames", async () => {
		const job = await run(
			request(
				"hls-high-level",
				`${base}/media/hls-high-level/master.m3u8?${SIGNATURE}`,
			),
		);
		expect(job?.phase).toBe("complete");
		const imported = join(root, "high-level.mp4");
		await writeFile(
			imported,
			uploads.get("hls-high-level/result.mp4") ?? new Uint8Array(),
		);
		// Read from disk: spawnSync blocks the event loop the test server runs on.
		const source = join(root, "hls-high-level", "stream0.m3u8");
		const level = (input: string) =>
			spawnSync({
				cmd: [
					"ffprobe",
					"-v",
					"error",
					"-protocol_whitelist",
					"file",
					"-select_streams",
					"v:0",
					"-show_entries",
					"stream=level",
					"-of",
					"default=nw=1:nk=1",
					input,
				],
			})
				.stdout.toString()
				.trim()
				// HLS inputs list the stream again under their program.
				.split("\n")[0];
		const frames = (input: string) =>
			spawnSync({
				cmd: [
					"ffmpeg",
					"-v",
					"error",
					"-protocol_whitelist",
					"file",
					"-i",
					input,
					"-map",
					"0:v:0",
					"-fps_mode",
					"passthrough",
					"-f",
					"md5",
					"-",
				],
			})
				.stdout.toString()
				.trim();
		expect(level(source)).toBe("61");
		expect(level(imported)).toBe("42");
		expect(frames(imported)).toMatch(/^MD5=/);
		expect(frames(imported)).toBe(frames(source));
	});

	test("stores VP9 DASH as the original WebM and reports it for deferred processing", async () => {
		const job = await run(
			request("dash-video", `${base}/media/dash/manifest.mpd?${SIGNATURE}`, {
				originalUpload: {
					key: "user/dash-video/raw-upload.webm",
					upload: { type: "put", url: `${base}/put/dash-video/raw.webm` },
				},
			}),
		);
		expect(job?.phase).toBe("complete");
		expect(job?.deferredSourceKey).toBe("user/dash-video/raw-upload.webm");
		expect(job?.metadata).toMatchObject({
			videoCodec: "vp9",
			audioCodec: "opus",
			width: 320,
		});
		expect(job?.metadata?.duration).toBeCloseTo(9, 0);
		expect(uploads.has("dash-video/result.mp4")).toBe(false);
		const original = join(root, "original.webm");
		await writeFile(
			original,
			uploads.get("dash-video/raw.webm") ?? new Uint8Array(),
		);
		const originalProbe = probe(original);
		expect(originalProbe.streams.map((s) => s.codec_name).sort()).toEqual([
			"opus",
			"vp9",
		]);
		const complete = webhooks.findLast(
			(payload) => payload.videoId === "dash-video",
		);
		expect(complete?.deferredSourceKey).toBe("user/dash-video/raw-upload.webm");
	}, 60_000);

	test("imports DASH timelines that end with a zero-length entry", async () => {
		const job = await run(
			request(
				"dash-zero",
				`${base}/media/dash/manifest-zero.mpd?${SIGNATURE}`,
				{
					originalUpload: {
						key: "user/dash-zero/raw-upload.webm",
						upload: { type: "put", url: `${base}/put/dash-zero/raw.webm` },
					},
				},
			),
		);
		expect(job?.phase).toBe("complete");
		expect(job?.deferredSourceKey).toBe("user/dash-zero/raw-upload.webm");
		expect(job?.metadata?.duration).toBeCloseTo(9, 0);
	}, 60_000);

	test("skips one segment Loom no longer has or cannot serve", async () => {
		const job = await run(
			request("hls-gap", `${base}/media/hls-gap/master.m3u8?${SIGNATURE}`),
		);
		expect(job?.phase).toBe("complete");
		const imported = join(root, "gap.mp4");
		await writeFile(
			imported,
			uploads.get("hls-gap/result.mp4") ?? new Uint8Array(),
		);
		expect(Number(probe(imported).format.duration)).toBeCloseTo(9, 0);
		const audioTimes = spawnSync({
			cmd: [
				"ffprobe",
				"-v",
				"error",
				"-select_streams",
				"a:0",
				"-show_entries",
				"packet=pts_time",
				"-of",
				"csv=p=0",
				imported,
			],
		})
			.stdout.toString()
			.trim()
			.split("\n")
			.map(Number);
		const gaps = audioTimes
			.slice(1)
			.map((time, index) => time - (audioTimes[index] ?? time))
			.filter((delta) => delta > 0.5);
		expect(gaps).toHaveLength(1);
		expect(gaps[0]).toBeCloseTo(2, 0);

		const timedOut = await run(
			request(
				"hls-tail-504",
				`${base}/media/hls-tail-504/master.m3u8?${SIGNATURE}`,
			),
		);
		expect(timedOut?.phase).toBe("complete");
		expect(
			sourceRequests.filter((path) =>
				path.endsWith("/hls-tail-504/stream2-004.ts"),
			),
		).toHaveLength(2);
		const tail = join(root, "tail-504.mp4");
		await writeFile(
			tail,
			uploads.get("hls-tail-504/result.mp4") ?? new Uint8Array(),
		);
		const output = probe(tail);
		expect(output.streams.map((stream) => stream.codec_type).sort()).toEqual([
			"audio",
			"video",
		]);
		expect(Number(output.format.duration)).toBeCloseTo(9, 0);
	}, 60_000);

	test("keeps the sound when Loom changes its track id partway", async () => {
		const packets: string[][] = [];
		for (const fixture of ["hls", "hls-new-track-id"]) {
			const videoId = `track-${fixture}`;
			const job = await run(
				request(videoId, `${base}/media/${fixture}/master.m3u8?${SIGNATURE}`),
			);
			expect(job?.phase).toBe("complete");
			const imported = join(root, `${videoId}.mp4`);
			await writeFile(
				imported,
				uploads.get(`${videoId}/result.mp4`) ?? new Uint8Array(),
			);
			const result = spawnSync({
				cmd: [
					"ffprobe",
					"-v",
					"error",
					"-select_streams",
					"a:0",
					"-show_entries",
					"packet=pts_time",
					"-of",
					"csv=p=0",
					imported,
				],
			});
			packets.push(result.stdout.toString().trim().split("\n"));
		}
		const [expected = [], actual = []] = packets;
		expect(expected.length).toBeGreaterThan(400);
		expect(actual).toEqual(expected);
	});

	test("joins two clips without a freeze, in step", async () => {
		const packets = async (fixture: string, stream: string) => {
			const imported = join(root, `packets-${fixture}.mp4`);
			await writeFile(
				imported,
				uploads.get(`join-${fixture}/result.mp4`) ?? new Uint8Array(),
			);
			const result = spawnSync({
				cmd: [
					"ffprobe",
					"-v",
					"error",
					"-select_streams",
					stream,
					"-show_entries",
					"packet=pts_time",
					"-of",
					"csv=p=0",
					imported,
				],
			});
			return result.stdout
				.toString()
				.trim()
				.split("\n")
				.map(Number)
				.sort((a, b) => a - b);
		};
		for (const fixture of ["hls", "hls-joined"]) {
			const job = await run(
				request(
					`join-${fixture}`,
					`${base}/media/${fixture}/master.m3u8?${SIGNATURE}`,
				),
			);
			expect(job?.phase).toBe("complete");
		}
		for (const stream of ["v:0", "a:0"]) {
			const one = await packets("hls", stream);
			const both = await packets("hls-joined", stream);
			expect(both).toHaveLength(one.length * 2);
			for (const [index, time] of one.entries()) {
				expect(Math.abs((both[index] ?? 0) - time)).toBeLessThan(0.001);
				const second = both[index + one.length] ?? 0;
				expect(Math.abs(second - time - 9)).toBeLessThan(0.06);
			}
		}
	});

	test("refuses a recording whose parts do not match its length", async () => {
		for (const [source, lengths] of [
			["hls-long-segment/master.m3u8", [undefined, 9, 60]],
			["hls-gap-in-time/master.m3u8", [9]],
			["hls-gap-and-tail/master.m3u8", [9]],
			["single.mp4", [undefined, 9, 27]],
		] as const)
			for (const expectedDurationSeconds of lengths) {
				const videoId = `mismatch-${source.replace("/", "-")}-${expectedDurationSeconds}`;
				const job = await run(
					request(videoId, `${base}/media/${source}?${SIGNATURE}`, {
						expectedDurationSeconds,
					}),
				);
				expect(job?.phase).toBe("error");
				expect(job?.error).toContain("do not match its length");
				expect(uploads.has(`${videoId}/result.mp4`)).toBe(false);
			}
	});

	test("imports a recording whose clock jumps ahead as before", async () => {
		const job = await run(
			request(
				"clock-jump",
				`${base}/media/hls-clock-jump/master.m3u8?${SIGNATURE}`,
				{ expectedDurationSeconds: 9 },
			),
		);
		expect(job?.error).toBeUndefined();
		expect(job?.phase).toBe("complete");
		expect(job?.metadata?.duration).toBeGreaterThan(8.9);
		expect(job?.metadata?.duration).toBeLessThan(9.2);
	});

	test("imports a recording whose last two segments list swapped lengths", async () => {
		const job = await run(
			request(
				"swapped-lengths",
				`${base}/media/hls-swapped-lengths/master.m3u8?${SIGNATURE}`,
				{ expectedDurationSeconds: 9 },
			),
		);
		expect(job?.error).toBeUndefined();
		expect(job?.phase).toBe("complete");
		expect(job?.metadata?.duration).toBeCloseTo(9, 0);
	});

	test("does not refuse a recording because of one length alone", async () => {
		for (const [source, expectedDurationSeconds] of [
			["hls/master.m3u8", 3],
			["hls/master.m3u8", 60],
			["hls-gap-in-time/master.m3u8", 18],
			["hls-gap-in-time/master.m3u8", undefined],
			["single.mp4", 29],
		] as const) {
			const job = await run(
				request("one-length", `${base}/media/${source}?${SIGNATURE}`, {
					expectedDurationSeconds,
				}),
			);
			expect(job?.error).toBeUndefined();
			expect(job?.phase).toBe("complete");
		}
	});

	test("fails when Loom is missing more segments than can be skipped", async () => {
		for (const fixture of ["hls-holes", "hls-504-holes"]) {
			const job = await run(
				request(fixture, `${base}/media/${fixture}/master.m3u8?${SIGNATURE}`),
			);
			expect(job?.phase).toBe("error");
			expect(job?.error).toContain("Loom is missing 2 of 5 audio segments");
		}
	}, 60_000);

	test("drops segments Loom lists past the end of the recording", async () => {
		const job = await run(
			request("hls-tail", `${base}/media/hls-tail/master.m3u8?${SIGNATURE}`, {
				expectedDurationSeconds: 9,
			}),
		);
		expect(job?.phase).toBe("complete");
		const imported = join(root, "tail.mp4");
		await writeFile(
			imported,
			uploads.get("hls-tail/result.mp4") ?? new Uint8Array(),
		);
		const output = probe(imported);
		expect(Number(output.format.duration)).toBeCloseTo(9, 0);
		expect(output.streams.map((stream) => stream.codec_type).sort()).toEqual([
			"audio",
			"video",
		]);
		expect(job?.metadata?.duration).toBeCloseTo(9, 0);
	});

	test("fails on segments past the end when the recording length is unknown", async () => {
		const job = await run(
			request(
				"hls-tail-unknown",
				`${base}/media/hls-tail/master.m3u8?${SIGNATURE}`,
			),
		);
		expect(job?.phase).toBe("error");
		expect(job?.error).toMatch(/Loom is missing 2 of 7 (audio|video) segments/);
	});

	test("fails when the missing segments fall inside the recording length", async () => {
		const job = await run(
			request(
				"hls-tail-short",
				`${base}/media/hls-tail/master.m3u8?${SIGNATURE}`,
				{ expectedDurationSeconds: 13 },
			),
		);
		expect(job?.phase).toBe("error");
		expect(job?.error).toMatch(/Loom is missing 2 of 7 (audio|video) segments/);
	});

	test("still fails on holes inside the recording when its length is known", async () => {
		const job = await run(
			request(
				"hls-holes-known",
				`${base}/media/hls-holes/master.m3u8?${SIGNATURE}`,
				{ expectedDurationSeconds: 9 },
			),
		);
		expect(job?.phase).toBe("error");
		expect(job?.error).toContain("Loom is missing 2 of 5 audio segments");
	});

	test("fails when segments past the end time out instead of being gone", async () => {
		const job = await run(
			request(
				"hls-tail-past-504",
				`${base}/media/hls-tail-past-504/master.m3u8?${SIGNATURE}`,
				{ expectedDurationSeconds: 9 },
			),
		);
		expect(job?.phase).toBe("error");
		expect(job?.error).toMatch(/Loom is missing 2 of 7 (audio|video) segments/);
	});

	test("fails when media resumes after missing segments past the end", async () => {
		const job = await run(
			request(
				"hls-tail-resumes",
				`${base}/media/hls-tail-resumes/master.m3u8?${SIGNATURE}`,
				{ expectedDurationSeconds: 9 },
			),
		);
		expect(job?.phase).toBe("error");
		expect(job?.error).toMatch(/Loom is missing 2 of 8 (audio|video) segments/);
	});

	test("imports an audio-only HLS recording with a still video track", async () => {
		const job = await run(
			request("hls-audio", `${base}/media/hls-audio/master.m3u8?${SIGNATURE}`),
		);
		expect(job?.phase).toBe("complete");
		expect(job?.deferredSourceKey).toBeUndefined();
		expect(job?.metadata).toMatchObject({
			width: 1280,
			height: 720,
			videoCodec: "h264",
			audioCodec: "aac",
		});
		expect(job?.metadata?.duration).toBeCloseTo(7, 0);
		expect(uploads.get("hls-audio/thumbnail.jpg")?.byteLength).toBeGreaterThan(
			0,
		);
	}, 60_000);

	test("keeps the full length of an audio-only recording with a missing segment", async () => {
		const job = await run(
			request(
				"hls-audio-gap",
				`${base}/media/hls-audio-gap/master.m3u8?${SIGNATURE}`,
			),
		);
		expect(job?.phase).toBe("complete");
		const imported = join(root, "audio-gap.mp4");
		await writeFile(
			imported,
			uploads.get("hls-audio-gap/result.mp4") ?? new Uint8Array(),
		);
		const output = probe(imported);
		expect(Number(output.format.duration)).toBeCloseTo(7, 0);
		expect(
			Number(
				output.streams.find((stream) => stream.codec_type === "video")
					?.start_time,
			),
		).toBe(0);
	}, 60_000);

	test.each([
		["H.264", []],
		["VP9", ["-c:v", "libvpx-vp9", "-deadline", "realtime", "-c:a", "libopus"]],
		["odd-sized", ["-s", "161x91", "-pix_fmt", "yuv444p"]],
	])("imports only the visible part of a trimmed %s file", async (_, args) => {
		writeFilm(
			join(root, "whole.mp4"),
			[
				{ seconds: 3, kind: VISIBLE },
				{ seconds: 1, kind: TRIMMED },
			],
			args,
		);
		trimFilm(join(root, "whole.mp4"), join(root, "trimmed.mp4"), [[0, 3]]);
		const job = await run(
			request("trimmed", `${base}/media/trimmed.mp4?${SIGNATURE}`),
		);
		expect(job?.phase).toBe("complete");
		expect(job?.metadata?.videoCodec).toBe("h264");
		expect(job?.metadata?.duration).toBeCloseTo(3, 1);
		const imported = join(root, "imported-trimmed.mp4");
		await writeFile(
			imported,
			uploads.get("trimmed/result.mp4") ?? new Uint8Array(),
		);
		expect(readFilm(imported, true)).toMatchObject({
			trimmedPictures: 0,
			trimmedSound: 0,
		});
		expect(readFilm(imported).pictures).toBeWithin(89, 92);
	});

	test("imports an Opus-only file as an MP4 with AAC audio", async () => {
		const job = await run(
			request("opus-only", `${base}/media/opus-only.webm?${SIGNATURE}`),
		);
		expect(job?.phase).toBe("complete");
		expect(job?.deferredSourceKey).toBeUndefined();
		expect(job?.metadata).toMatchObject({
			videoCodec: "h264",
			audioCodec: "aac",
		});
		expect(job?.metadata?.duration).toBeCloseTo(5, 0);
		expect(uploads.get("opus-only/result.mp4")?.byteLength).toBeGreaterThan(
			10_000,
		);
	}, 60_000);

	test("imports a DASH recording that only has audio with a still video track", async () => {
		const job = await run(
			request(
				"dash-audio",
				`${base}/media/dash-audio/manifest.mpd?${SIGNATURE}`,
			),
		);
		expect(job?.phase).toBe("complete");
		expect(job?.deferredSourceKey).toBeUndefined();
		expect(job?.metadata).toMatchObject({
			width: 1280,
			height: 720,
			videoCodec: "h264",
			audioCodec: "aac",
		});
		expect(job?.metadata?.duration).toBeCloseTo(6, 0);
	}, 60_000);

	test("imports the video when the audio rendition has no segments", async () => {
		const job = await run(
			request(
				"hls-empty-audio",
				`${base}/media/hls-empty-audio/master.m3u8?${SIGNATURE}`,
			),
		);
		expect(job?.phase).toBe("complete");
		expect(job?.metadata).toMatchObject({
			width: 320,
			videoCodec: "h264",
			audioCodec: null,
		});
		expect(job?.metadata?.duration).toBeCloseTo(9, 0);
		expect(
			sourceRequests.some(
				(path) =>
					path.startsWith("/media/hls-empty-audio/") &&
					path.includes("stream2-"),
			),
		).toBe(false);
	}, 60_000);

	test("imports the audio when the video rendition has no segments", async () => {
		const job = await run(
			request(
				"hls-empty-video",
				`${base}/media/hls-empty-video/master.m3u8?${SIGNATURE}`,
			),
		);
		expect(job?.phase).toBe("complete");
		expect(job?.metadata).toMatchObject({
			width: 1280,
			height: 720,
			videoCodec: "h264",
			audioCodec: "aac",
		});
		expect(job?.metadata?.duration).toBeCloseTo(7, 0);
		expect(
			sourceRequests.some(
				(path) =>
					path.startsWith("/media/hls-empty-video/") && path.includes("video-"),
			),
		).toBe(false);
	});

	test("imports video that starts several seconds after the audio", async () => {
		const job = await run(
			request(
				"hls-late-video",
				`${base}/media/hls-late-video/master.m3u8?${SIGNATURE}`,
			),
		);
		expect(job?.phase).toBe("complete");
		expect(job?.metadata).toMatchObject({
			width: 320,
			height: 240,
			videoCodec: "h264",
			audioCodec: "aac",
		});
		expect(job?.metadata?.duration).toBeCloseTo(10, 0);
		const imported = join(root, "late-video.mp4");
		await writeFile(
			imported,
			uploads.get("hls-late-video/result.mp4") ?? new Uint8Array(),
		);
		const output = probe(imported);
		expect(
			streamStart(output, "video") - streamStart(output, "audio"),
		).toBeCloseTo(6, 1);
	});

	test("fails instead of dropping the picture when a lower variant has video", async () => {
		const job = await run(
			request(
				"hls-empty-top",
				`${base}/media/hls-empty-top/master.m3u8?${SIGNATURE}`,
			),
		);
		expect(job?.phase).toBe("error");
		expect(job?.error).toContain("HLS playlist has no media segments");
	});

	test("still fails when no rendition has segments", async () => {
		const job = await run(
			request("hls-empty", `${base}/media/hls-empty/master.m3u8?${SIGNATURE}`),
		);
		expect(job?.phase).toBe("error");
		expect(job?.error).toBe("HLS playlist has no media segments");
	}, 60_000);

	test("rebuilds Loom playlists that are gone from the segments still stored", async () => {
		const job = await run(
			request(
				"loom-lost",
				`${base}/media/loom-lost/${LOOM_RESOURCE}/playlist.m3u8?${SIGNATURE}`,
			),
		);
		expect(job?.phase).toBe("complete");
		expect(job?.metadata).toMatchObject({
			width: 320,
			height: 240,
			videoCodec: "h264",
			audioCodec: "aac",
		});
		expect(job?.metadata?.duration).toBeCloseTo(10, 0);
	});

	test("keeps the playlist error when rebuilt Loom segments have a hole", async () => {
		for (const copy of [
			"loom-lost-hole",
			"loom-lost-audio",
			"loom-lost-audio-hole",
		]) {
			const job = await run(
				request(
					copy,
					`${base}/media/${copy}/${LOOM_RESOURCE}/playlist.m3u8?${SIGNATURE}`,
				),
			);
			expect(job?.phase).toBe("error");
			expect(job?.error).toContain("Failed to fetch HLS playlist: 404");
		}
	});

	test("re-encodes AAC audio that cannot be stream copied", async () => {
		const job = await run(
			request(
				"hls-torn-aac",
				`${base}/media/hls-torn-aac/master.m3u8?${SIGNATURE}`,
			),
		);
		expect(job?.phase).toBe("complete");
		expect(job?.metadata).toMatchObject({
			width: 320,
			videoCodec: "h264",
			audioCodec: "aac",
		});
		const imported = join(root, "torn-aac.mp4");
		await writeFile(
			imported,
			uploads.get("hls-torn-aac/result.mp4") ?? new Uint8Array(),
		);
		const output = probe(imported);
		expect(Number(output.format.duration)).toBeCloseTo(9, 0);
		expect(
			streamStart(output, "audio") - streamStart(output, "video"),
		).toBeCloseTo(0.25, 1);
	}, 60_000);

	test("fails VP9 sources that have nowhere to store the original", async () => {
		const job = await run(
			request("dash-no-target", `${base}/media/dash/manifest.mpd?${SIGNATURE}`),
		);
		expect(job?.phase).toBe("error");
		expect(job?.error).toContain("original upload target");
	}, 60_000);

	test("fails without retrying forever when segments are not signed", async () => {
		const job = await run(
			request("unsigned", `${base}/media/hls/master.m3u8?Policy=x`),
		);
		expect(job?.phase).toBe("error");
		expect(job?.error).toContain("403");
	}, 60_000);

	test("refuses sources outside the allowed hosts", async () => {
		const job = await run(
			request("foreign", "https://example.com/master.m3u8?Policy=x"),
		);
		expect(job?.phase).toBe("error");
		expect(job?.error).toContain("not allowed");
	});

	test.each(["complete", "error"] as const)(
		"releases staging files before the %s webhook",
		async (phase) => {
			const videoId = `staging-before-${phase}`;
			const job = await run(
				request(videoId, `${base}/open/opus-only.webm`, {
					outputPresignedUrl:
						phase === "complete"
							? `${base}/put/${videoId}/result.mp4`
							: `${base}/missing-output`,
					thumbnailPresignedUrl: undefined,
					previewGifPresignedUrl: undefined,
				}),
			);
			expect(job?.phase).toBe(phase);
			expect(terminalWorkDirs.get(videoId)).toEqual(
				phase === "complete" ? [[], []] : [[]],
			);
			expect(job?.terminalWebhookAcknowledgedAt).toBeTypeOf("number");
		},
	);

	test("removes a rendered GIF and staging before the cancelled webhook", async () => {
		const videoId = "staging-before-cancelled";
		const workRoot = settings().workRoot;
		const controller = new AbortController();
		const thumbnailReceived = Promise.withResolvers<void>();
		const releaseThumbnail = Promise.withResolvers<void>();
		const snapshots: { workspace: string[]; gifExists: boolean }[] = [];
		const waitSignal = AbortSignal.timeout(4_000);
		const tempDir = await ensureInstanceDir(join(tmpdir(), "cap-media-server"));
		const existing = new Set(await readdir(tempDir));
		let gifPath: string | undefined;
		const receiver = Bun.serve({
			hostname: "127.0.0.1",
			port: 0,
			async fetch(request) {
				if (request.method === "PUT") {
					await request.arrayBuffer();
					thumbnailReceived.resolve();
					await releaseThumbnail.promise;
					return new Response(null, { headers: { ETag: '"thumbnail"' } });
				}

				const { phase } = (await request.json()) as { phase?: string };
				if (phase === "cancelled" && gifPath) {
					snapshots.push({
						workspace: (await readdir(workRoot)).filter((name) =>
							name.startsWith(`${videoId}-`),
						),
						gifExists: await Bun.file(gifPath).exists(),
					});
				}
				return Response.json({ success: true });
			},
		});
		const receiverOrigin = `http://127.0.0.1:${receiver.port}`;
		const imported = run(
			request(videoId, `${base}/open/opus-only.webm`, {
				thumbnailPresignedUrl: `${receiverOrigin}/thumbnail.jpg`,
				webhookUrl: `${receiverOrigin}/webhook`,
			}),
			controller.signal,
		);
		try {
			const abort = new Promise<never>((_, reject) =>
				waitSignal.addEventListener("abort", () => reject(waitSignal.reason), {
					once: true,
				}),
			);
			await Promise.race([thumbnailReceived.promise, abort]);
			gifPath = await waitForPreviewGif(tempDir, existing, waitSignal);

			while (getActiveSubprocessCount() > 0) {
				waitSignal.throwIfAborted();
				await yieldToEventLoop();
			}
			const gif = await readFile(gifPath);
			expect(gif.subarray(0, 3).toString()).toBe("GIF");
			expect(gif.at(-1)).toBe(0x3b);
			expect(await readdir(workRoot)).toEqual(
				expect.arrayContaining([
					expect.stringMatching(/^staging-before-cancelled-/),
				]),
			);

			controller.abort();
			const job = await imported;
			expect(job?.phase).toBe("cancelled");
			expect(job?.terminalWebhookAcknowledgedAt).toBeTypeOf("number");
			expect(snapshots).toEqual([{ workspace: [], gifExists: false }]);
		} finally {
			controller.abort();
			releaseThumbnail.resolve();
			try {
				await imported;
			} finally {
				receiver.stop(true);
				if (gifPath) await rm(gifPath, { force: true });
			}
		}
	});

	test("leaves no working files behind", async () => {
		expect(await readdir(join(root, "work"))).toEqual([]);
	});
});
