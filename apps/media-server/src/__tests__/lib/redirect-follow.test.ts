import { afterEach, describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { MediaAddressError } from "../../lib/media-address-guard";
import { extractAudio } from "../../lib/media-audio";
import { MediaInputPolicyError } from "../../lib/media-input-policy";
import { probeVideo } from "../../lib/media-probe";
import {
	downloadVideoToTemp,
	generateThumbnail,
	materializeHlsPlaylist,
	materializeMpdAsHlsPlaylist,
	materializeMpdManifest,
} from "../../lib/media-video";
import { verifyRecording } from "../../lib/recording-verification";

const video = readFileSync(
	join(import.meta.dir, "..", "fixtures", "test-with-audio.mp4"),
);

const savedInternalHosts = process.env.MEDIA_SERVER_INTERNAL_MEDIA_HOSTS;
const servers: ReturnType<typeof Bun.serve>[] = [];
const tempDirs: string[] = [];

afterEach(async () => {
	for (const server of servers.splice(0)) server.stop(true);
	await Promise.all(
		tempDirs.splice(0).map((dir) => rm(dir, { recursive: true, force: true })),
	);
	if (savedInternalHosts === undefined)
		delete process.env.MEDIA_SERVER_INTERNAL_MEDIA_HOSTS;
	else process.env.MEDIA_SERVER_INTERNAL_MEDIA_HOSTS = savedInternalHosts;
});

function startServer(
	handler: (request: Request) => Response | Promise<Response>,
	hostname = "127.0.0.1",
) {
	const server = Bun.serve({ hostname, port: 0, fetch: handler });
	servers.push(server);
	return server;
}

async function makeTempDir() {
	const dir = await mkdtemp(join(tmpdir(), "cap-manifest-guard-"));
	tempDirs.push(dir);
	return dir;
}

describe("redirects to a private address", () => {
	function privateRedirectServer() {
		let secretHits = 0;
		let firstHits = 0;
		const server = startServer((request): Response => {
			const url = new URL(request.url);
			if (url.pathname === "/secret") {
				secretHits += 1;
				return new Response(video, {
					headers: { "content-type": "video/mp4" },
				});
			}
			firstHits++;
			const destination = new URL("/secret", server.url);
			destination.hostname = "127.0.0.2";
			return new Response(null, {
				status: 302,
				headers: {
					location: destination.toString(),
				},
			});
		});

		return {
			server,
			firstHits: () => firstHits,
			url: `${server.url}clip.mp4`,
			secretHits: () => secretHits,
		};
	}

	test("probe does not fetch the redirect target", async () => {
		const target = privateRedirectServer();
		await expect(probeVideo(target.url)).rejects.toBeInstanceOf(
			MediaInputPolicyError,
		);
		expect(target.firstHits()).toBeGreaterThan(0);
		expect(target.secretHits()).toBe(0);
	});

	test("probe preserves URL policy refusals before reading the input", async () => {
		await expect(
			probeVideo("https://169.254.169.254/video.mp4"),
		).rejects.toBeInstanceOf(MediaAddressError);
	});

	test("audio extraction does not fetch the redirect target", async () => {
		const target = privateRedirectServer();
		await expect(extractAudio(target.url)).rejects.toThrow();
		expect(target.firstHits()).toBeGreaterThan(0);
		expect(target.secretHits()).toBe(0);
	});

	test("thumbnail generation does not fetch the redirect target", async () => {
		const target = privateRedirectServer();
		await expect(generateThumbnail(target.url, 1)).rejects.toThrow();
		expect(target.firstHits()).toBeGreaterThan(0);
		expect(target.secretHits()).toBe(0);
	});

	test("recording verification does not fetch the redirect target", async () => {
		const target = privateRedirectServer();
		await expect(
			verifyRecording(target.url, {
				allowObservedDuration: true,
				requireAudio: false,
			}),
		).rejects.toThrow("403");
		expect(target.firstHits()).toBeGreaterThan(0);
		expect(target.secretHits()).toBe(0);
	});

	test("parallel ranged downloads do not fetch the redirect target", async () => {
		const previousConcurrency = process.env.MEDIA_SERVER_DOWNLOAD_CONCURRENCY;
		process.env.MEDIA_SERVER_DOWNLOAD_CONCURRENCY = "4";
		const target = privateRedirectServer();
		try {
			await expect(downloadVideoToTemp(target.url, "mp4")).rejects.toThrow(
				MediaInputPolicyError,
			);
			expect(target.firstHits()).toBeGreaterThan(0);
			expect(target.secretHits()).toBe(0);
		} finally {
			if (previousConcurrency === undefined) {
				delete process.env.MEDIA_SERVER_DOWNLOAD_CONCURRENCY;
			} else {
				process.env.MEDIA_SERVER_DOWNLOAD_CONCURRENCY = previousConcurrency;
			}
		}
	});
});

describe("guarded manifest fetches and DASH rewriting", () => {
	test("rejects a cross-origin private child HLS playlist even when wildcard internal hosts are enabled", async () => {
		process.env.MEDIA_SERVER_INTERNAL_MEDIA_HOSTS = "*";
		let internalHits = 0;
		const internal = startServer(() => {
			internalHits++;
			return new Response("#EXTM3U\n#EXTINF:1,\nseg.ts\n#EXT-X-ENDLIST");
		}, "127.0.0.2");
		const root = startServer(
			() =>
				new Response(
					`#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000\n${internal.url}child.m3u8\n`,
				),
		);
		const dir = await makeTempDir();
		await expect(
			materializeHlsPlaylist(`${root.url}master.m3u8`, dir),
		).rejects.toBeInstanceOf(MediaInputPolicyError);
		expect(internalHits).toBe(0);
	});

	test("caps manifest size while streaming unstated content lengths", async () => {
		const chunk = new Uint8Array(1024 * 1024);
		const server = startServer(
			() =>
				new Response(
					new ReadableStream({
						start(controller) {
							for (let i = 0; i < 9; i++) controller.enqueue(chunk);
							controller.close();
						},
					}),
				),
		);
		const dir = await makeTempDir();
		await expect(
			materializeHlsPlaylist(`${server.url}large.m3u8`, dir),
		).rejects.toThrow("Media manifest size limit exceeded");
	});

	test("caps the number of playlists fetched in an HLS tree", async () => {
		let hits = 0;
		const server = startServer((request) => {
			hits++;
			const path = new URL(request.url).pathname;
			if (path === "/master.m3u8") {
				const children = Array.from(
					{ length: 260 },
					(_, i) => `#EXT-X-STREAM-INF:BANDWIDTH=1000\nchild-${i}.m3u8`,
				).join("\n");
				return new Response(`#EXTM3U\n${children}\n`);
			}
			return new Response("#EXTM3U\n#EXTINF:1,\nseg.ts\n#EXT-X-ENDLIST");
		});
		const dir = await makeTempDir();
		await expect(
			materializeHlsPlaylist(`${server.url}master.m3u8`, dir),
		).rejects.toThrow("Playlist resource count limit exceeded");
		expect(hits).toBeLessThanOrEqual(256);
	});

	test("drops MPD Location and resolves sibling BaseURLs against their enclosing base", async () => {
		const server = startServer(
			() =>
				new Response(
					`<MPD><Location>../elsewhere/updated.mpd</Location><Period><AdaptationSet><Representation><BaseURL>primary/video.mp4</BaseURL><BaseURL>backup/video.mp4</BaseURL><SegmentBase indexRange="0-20"/></Representation></AdaptationSet></Period></MPD>`,
				),
		);
		const dir = await makeTempDir();
		const path = await materializeMpdManifest(
			`${server.url}video/manifest.mpd?token=1`,
			dir,
		);
		const content = await readFile(path, "utf8");
		expect(content).not.toContain("Location");
		expect(content).toContain(
			`<BaseURL>${server.url}video/primary/video.mp4?token=1</BaseURL>`,
		);
		expect(content).toContain(
			`<BaseURL>${server.url}video/backup/video.mp4?token=1</BaseURL>`,
		);
		expect(content).not.toContain("primary/backup/video.mp4");
	});

	test("rewrites single-quoted and spaced DASH attributes against the manifest base", async () => {
		const server = startServer(
			() =>
				new Response(
					`<MPD><Period><AdaptationSet><Representation><SegmentList><Initialization sourceURL = 'init.mp4'/><SegmentURL media = 'segment.m4s'/></SegmentList></Representation></AdaptationSet></Period></MPD>`,
				),
		);
		const dir = await makeTempDir();
		const path = await materializeMpdManifest(`${server.url}manifest.mpd`, dir);
		const content = await readFile(path, "utf8");
		expect(content).toContain(`sourceURL="${server.url}init.mp4"`);
		expect(content).toContain(`media="${server.url}segment.m4s"`);
	});

	test("inherits a Period SegmentTemplate and SegmentTimeline through Representation overrides", async () => {
		const server = startServer(
			() =>
				new Response(`<MPD mediaPresentationDuration="PT2S"><Period>
					<SegmentTemplate timescale="1" media="seg-$Number$.m4s" initialization="init.mp4"><SegmentTimeline><S d="1" r="1"/></SegmentTimeline></SegmentTemplate>
					<AdaptationSet contentType="video"><Representation id="v" bandwidth="1000"><SegmentTemplate startNumber="3"/></Representation></AdaptationSet>
				</Period></MPD>`),
		);
		const dir = await makeTempDir();
		const masterPath = await materializeMpdAsHlsPlaylist(
			`${server.url}manifest.mpd`,
			dir,
		);
		const master = await readFile(masterPath, "utf8");
		const variantPath = master
			.split("\n")
			.find((line) => line.trim().endsWith(".m3u8"));
		expect(variantPath).toBeDefined();
		const variant = await readFile(variantPath ?? "", "utf8");
		expect(variant).toContain(`${server.url}init.mp4`);
		expect(variant).toContain(`${server.url}seg-3.m4s`);
		expect(variant).toContain(`${server.url}seg-4.m4s`);
	});
});
