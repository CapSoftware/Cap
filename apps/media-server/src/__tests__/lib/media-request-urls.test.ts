import { describe, expect, test } from "bun:test";
import {
	createGuardedMediaFetch,
	fetchGuardedMedia,
	MediaAddressError,
} from "../../lib/media-address-guard";
import { collectUrls } from "../../lib/media-request-urls";

describe("collectUrls", () => {
	test("collects nested url fields only", () => {
		expect(
			collectUrls({
				videoUrl: "http://a/1",
				name: "http://not-a-url-field",
				segments: [{ url: "http://b/2" }],
				videoSegmentUrls: ["http://c/3"],
			}),
		).toEqual(["http://a/1", "http://b/2", "http://c/3"]);
	});
});

test("internal hosts still reject reserved addresses", async () => {
	const url = "http://storage.internal/latest";
	const guarded = createGuardedMediaFetch(url, {
		privateHosts: new Set(["storage.internal"]),
		resolveHost: async () => ["169.254.169.254"],
	});
	await expect(guarded(url)).rejects.toBeInstanceOf(MediaAddressError);
});

test("resolves relative redirects against the checked hostname", async () => {
	const hosts: string[] = [];
	const server = Bun.serve({
		hostname: "127.0.0.1",
		port: 0,
		fetch(request) {
			hosts.push(request.headers.get("host") ?? "");
			return new URL(request.url).pathname === "/start"
				? new Response(null, { status: 302, headers: { location: "/end" } })
				: new Response("ok");
		},
	});
	try {
		const origin = `http://storage.internal:${server.port}`;
		const guarded = createGuardedMediaFetch(origin, {
			privateHosts: new Set(["storage.internal"]),
			resolveHost: async () => ["127.0.0.1"],
		});
		const response = await guarded(`${origin}/start`);
		expect(await response.text()).toBe("ok");
		expect(response.url).toBe(`${origin}/end`);
		expect(hosts).toEqual([new URL(origin).host, new URL(origin).host]);
	} finally {
		server.stop(true);
	}
});

test.each(["manual", "error"] as const)(
	"never forwards callback secrets with redirect mode %s",
	async (redirect) => {
		const paths: string[] = [];
		const server = Bun.serve({
			port: 0,
			fetch(request) {
				paths.push(new URL(request.url).pathname);
				return new Response(null, {
					status: 307,
					headers: { location: "/target" },
				});
			},
		});
		try {
			const request = fetchGuardedMedia(new URL("callback", server.url).href, {
				method: "POST",
				redirect,
				headers: { "x-media-server-secret": "test-secret" },
				body: "details",
			});
			if (redirect === "error")
				await expect(request).rejects.toThrow("Redirects are not allowed");
			else expect((await request).status).toBe(307);
			expect(paths).toEqual(["/callback"]);
		} finally {
			server.stop(true);
		}
	},
);

test.each(["PUT", "POST"])(
	"retries a refused %s connection at the next checked address",
	async (method) => {
		const bodies: string[] = [];
		const server = Bun.serve({
			hostname: "127.0.0.1",
			port: 0,
			async fetch(request) {
				bodies.push(await request.text());
				return new Response(null, { status: 204 });
			},
		});
		try {
			const url = `http://storage.internal:${server.port}/upload`;
			const guarded = createGuardedMediaFetch(url, {
				privateHosts: new Set(["storage.internal"]),
				resolveHost: async () => ["127.0.0.2", "127.0.0.1"],
			});
			const response = await guarded(url, {
				method,
				body: method === "PUT" ? new Blob(["upload"]) : "upload",
			});
			expect(response.status).toBe(204);
			expect(bodies).toEqual(["upload"]);
		} finally {
			server.stop(true);
		}
	},
);

test("does not retry a streaming upload on a second address", async () => {
	let hits = 0;
	const server = Bun.serve({
		hostname: "127.0.0.1",
		port: 0,
		fetch() {
			hits++;
			return new Response(null, { status: 204 });
		},
	});
	try {
		const url = `http://storage.internal:${server.port}/upload`;
		const guarded = createGuardedMediaFetch(url, {
			privateHosts: new Set(["storage.internal"]),
			resolveHost: async () => ["127.0.0.2", "127.0.0.1"],
		});
		await expect(
			guarded(url, { method: "PUT", body: new Blob(["upload"]).stream() }),
		).rejects.toThrow();
		expect(hits).toBe(0);
	} finally {
		server.stop(true);
	}
});
