import { Agent, createServer, get } from "node:http";
import { Agent as HttpsAgent } from "node:https";
import type { AddressInfo } from "node:net";
import { beforeEach, describe, expect, it, vi } from "vitest";

const env = vi.hoisted(() => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: "true" as string | undefined },
	NODE_ENV: "production",
}));

vi.mock("@cap/env", () => env);

import {
	isBlockedS3Endpoint,
	isDisallowedS3Endpoint,
	isPrivateAddress,
	publicOnlyLookup,
	publicOnlyS3Agents,
	shouldBlockPrivateS3Endpoints,
} from "@/lib/s3-endpoint-policy";

const resolveTo = (addresses: string[]) => async () => addresses;

describe("isPrivateAddress", () => {
	it.each([
		"127.0.0.1",
		"10.1.2.3",
		"172.16.0.1",
		"192.168.1.10",
		"169.254.169.254",
		"100.64.0.1",
		"0.0.0.0",
		"::",
		"::1",
		"fc00::1",
		"fd12::1",
		"fe80::1",
		"fe90::1",
		"febf::1",
		"ff02::1",
		"::127.0.0.1",
		"::7f00:1",
		"::8.8.8.8",
		"::ffff:127.0.0.1",
		"::ffff:7f00:1",
		"::ffff:a9fe:a9fe",
		"::ffff:10.0.0.1",
		"0:0:0:0:0:ffff:7f00:1",
		"64:ff9b::a9fe:a9fe",
		"not-an-ip",
	])("blocks %s", (address) => {
		expect(isPrivateAddress(address)).toBe(true);
	});

	it.each([
		"8.8.8.8",
		"52.216.1.1",
		"::ffff:8.8.8.8",
		"2600:1f18::1",
		"2001:4860:4860::8888",
	])("allows %s", (address) => {
		expect(isPrivateAddress(address)).toBe(false);
	});

	// The webhook ranges (documentation, 6to4, Teredo, discard, local NAT64)
	// must not catch the public addresses storage providers answer with.
	it.each([
		"3.5.140.2",
		"52.92.16.1",
		"104.16.0.1",
		"162.159.140.1",
		"172.67.1.1",
		"34.120.0.1",
		"2001:200::1",
		"2001:db9::1",
		"2003::1",
		"2600:9000::1",
		"2606:4700::1111",
		"2a06:98c1::1",
		"2a00:1450::1",
	])("still allows the public storage address %s", (address) => {
		expect(isPrivateAddress(address)).toBe(false);
	});

	it.each([
		"192.0.2.1",
		"192.88.99.1",
		"198.51.100.1",
		"203.0.113.1",
		"64:ff9b:1::a00:1",
		"100::1",
		"2001::1",
		"2001:0:ffff::1",
		"2001:db8::1",
		"2002:a9fe:a9fe::1",
	])("blocks the reserved address %s", (address) => {
		expect(isPrivateAddress(address)).toBe(true);
	});
});

describe("address ranges", () => {
	it.each([
		["0.0.0.0/8", "0.0.0.0", "0.255.255.255"],
		["10.0.0.0/8", "10.0.0.0", "10.255.255.255"],
		["100.64.0.0/10", "100.64.0.0", "100.127.255.255"],
		["127.0.0.0/8", "127.0.0.0", "127.255.255.255"],
		["169.254.0.0/16", "169.254.0.0", "169.254.255.255"],
		["172.16.0.0/12", "172.16.0.0", "172.31.255.255"],
		["192.0.0.0/24", "192.0.0.0", "192.0.0.255"],
		["192.0.2.0/24", "192.0.2.0", "192.0.2.255"],
		["192.88.99.0/24", "192.88.99.0", "192.88.99.255"],
		["192.168.0.0/16", "192.168.0.0", "192.168.255.255"],
		["198.18.0.0/15", "198.18.0.0", "198.19.255.255"],
		["198.51.100.0/24", "198.51.100.0", "198.51.100.255"],
		["203.0.113.0/24", "203.0.113.0", "203.0.113.255"],
		["224.0.0.0/4", "224.0.0.0", "239.255.255.255"],
		["240.0.0.0/4", "240.0.0.0", "255.255.255.255"],
		["::/96", "::", "::ffff:ffff"],
		["::ffff:0:0:0/96", "::ffff:0:0:0", "::ffff:0:ffff:ffff"],
		["64:ff9b::/96", "64:ff9b::", "64:ff9b::ffff:ffff"],
		["64:ff9b:1::/48", "64:ff9b:1::", "64:ff9b:1:ffff:ffff:ffff:ffff:ffff"],
		["100::/64", "100::", "100:0:0:0:ffff:ffff:ffff:ffff"],
		["100:0:0:1::/64", "100:0:0:1::", "100:0:0:1:ffff:ffff:ffff:ffff"],
		["2001::/23", "2001::", "2001:1ff:ffff:ffff:ffff:ffff:ffff:ffff"],
		["2001:db8::/32", "2001:db8::", "2001:db8:ffff:ffff:ffff:ffff:ffff:ffff"],
		["2002::/16", "2002::", "2002:ffff:ffff:ffff:ffff:ffff:ffff:ffff"],
		["3fff::/20", "3fff::", "3fff:fff:ffff:ffff:ffff:ffff:ffff:ffff"],
		["5f00::/16", "5f00::", "5f00:ffff:ffff:ffff:ffff:ffff:ffff:ffff"],
		["fc00::/7", "fc00::", "fdff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"],
		["fe80::/10", "fe80::", "febf:ffff:ffff:ffff:ffff:ffff:ffff:ffff"],
		["fec0::/10", "fec0::", "feff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"],
		["ff00::/8", "ff00::", "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"],
	])("covers %s from first to last address", (_range, first, last) => {
		expect(isPrivateAddress(first)).toBe(true);
		expect(isPrivateAddress(last)).toBe(true);
	});

	it.each([
		"1.0.0.0",
		"9.255.255.255",
		"11.0.0.0",
		"100.63.255.255",
		"100.128.0.0",
		"172.15.255.255",
		"172.32.0.0",
		"192.0.1.0",
		"192.167.255.255",
		"192.169.0.0",
		"198.17.255.255",
		"198.20.0.0",
		"223.255.255.255",
		"2001:200::",
		"2001:db7:ffff::1",
		"2003::",
		"3ffe:ffff::1",
		"3fff:1000::",
	])("leaves the neighbour %s alone", (address) => {
		expect(isPrivateAddress(address)).toBe(false);
	});
});

describe("isBlockedS3Endpoint", () => {
	it.each([
		"http://127.0.0.1:9000",
		"http://[::1]:9000",
		"http://[::ffff:127.0.0.1]",
		"http://[::ffff:a9fe:a9fe]",
		"http://[::127.0.0.1]",
		"http://0x7f000001",
		"http://localhost:9000",
		"http://minio.localhost",
		"http://metadata.google.internal",
		"http://user:pass@s3.example.com",
		"ftp://s3.example.com",
		"not a url",
	])("blocks %s without resolving", async (endpoint) => {
		const resolve = vi.fn(resolveTo(["52.216.1.1"]));
		await expect(isBlockedS3Endpoint(endpoint, resolve)).resolves.toBe(true);
		expect(resolve).not.toHaveBeenCalled();
	});

	it("blocks hostnames that resolve to any private address", async () => {
		await expect(
			isBlockedS3Endpoint(
				"https://s3.example.com",
				resolveTo(["52.216.1.1", "10.0.0.5"]),
			),
		).resolves.toBe(true);
	});

	// Main refused a name when any address in its answer was private. That
	// stays true for those ranges. The ranges added for webhooks only drop
	// their own addresses, so the public one is still used.
	it.each([
		["a 6to4 AAAA", ["52.216.1.1", "2002:a00:1::1"]],
		["a Teredo AAAA", ["52.216.1.1", "2001:0:4136:e378::1"]],
		["a local-use NAT64 AAAA", ["52.216.1.1", "64:ff9b:1::a00:1"]],
		["a documentation address", ["203.0.113.9", "52.216.1.1"]],
		["a discard prefix AAAA", ["2600:1f18::1", "100::1"]],
	])("allows a public address next to %s", async (_label, addresses) => {
		await expect(
			isBlockedS3Endpoint("https://s3.example.com", resolveTo(addresses)),
		).resolves.toBe(false);
	});

	it.each([
		["loopback", ["52.216.1.1", "127.0.0.1"]],
		["a private v4", ["52.216.1.1", "192.168.0.7"]],
		["unique local v6", ["2600:1f18::1", "fd00::1"]],
		["NAT64 of a private v4", ["52.216.1.1", "64:ff9b::a00:1"]],
		["a mapped private v4", ["52.216.1.1", "::ffff:10.0.0.1"]],
		["a reserved and a private address", ["2002:a00:1::1", "10.0.0.1"]],
	])("still blocks a public address next to %s", async (_label, addresses) => {
		await expect(
			isBlockedS3Endpoint("https://s3.example.com", resolveTo(addresses)),
		).resolves.toBe(true);
	});

	it("blocks a name whose only addresses are reserved", async () => {
		await expect(
			isBlockedS3Endpoint(
				"https://s3.example.com",
				resolveTo(["2002:a00:1::1", "192.0.2.1"]),
			),
		).resolves.toBe(true);
	});

	it("blocks hostnames that do not resolve", async () => {
		await expect(
			isBlockedS3Endpoint("https://s3.example.com", async () => {
				throw new Error("ENOTFOUND");
			}),
		).resolves.toBe(true);
	});

	it("allows public endpoints", async () => {
		await expect(
			isBlockedS3Endpoint(
				"https://s3.us-east-1.amazonaws.com",
				resolveTo(["52.216.1.1", "2600:1f18::1"]),
			),
		).resolves.toBe(false);
		await expect(
			isBlockedS3Endpoint("https://8.8.8.8", resolveTo([])),
		).resolves.toBe(false);
	});
});

describe("publicOnlyLookup", () => {
	it("refuses connections whose hostname resolves to a private address", async () => {
		const server = createServer((_, response) => response.end("ok"));
		await new Promise<void>((resolve) =>
			server.listen(0, "127.0.0.1", resolve),
		);
		const { port } = server.address() as AddressInfo;

		try {
			const error = await new Promise<NodeJS.ErrnoException | null>(
				(resolve) => {
					get(
						`http://localhost:${port}/`,
						{ agent: new Agent({ lookup: publicOnlyLookup }), family: 4 },
						(response) => {
							response.resume();
							resolve(null);
						},
					).on("error", resolve);
				},
			);

			expect(error?.message).toContain("Refused to connect to private address");
		} finally {
			server.close();
		}
	});
});

describe("shouldBlockPrivateS3Endpoints", () => {
	beforeEach(() => {
		env.buildEnv.NEXT_PUBLIC_IS_CAP = "true";
		env.NODE_ENV = "production";
	});

	it("only enforces on Cap Cloud production", () => {
		expect(shouldBlockPrivateS3Endpoints()).toBe(true);

		env.NODE_ENV = "development";
		expect(shouldBlockPrivateS3Endpoints()).toBe(false);

		env.NODE_ENV = "production";
		env.buildEnv.NEXT_PUBLIC_IS_CAP = undefined;
		expect(shouldBlockPrivateS3Endpoints()).toBe(false);
	});
});

describe("isDisallowedS3Endpoint", () => {
	beforeEach(() => {
		env.buildEnv.NEXT_PUBLIC_IS_CAP = "true";
		env.NODE_ENV = "production";
	});

	it("blocks private endpoints on Cap Cloud production", async () => {
		await expect(isDisallowedS3Endpoint("http://127.0.0.1:9000")).resolves.toBe(
			true,
		);
		await expect(isDisallowedS3Endpoint("https://8.8.8.8")).resolves.toBe(
			false,
		);
	});

	it("leaves an empty endpoint to the AWS default", async () => {
		await expect(isDisallowedS3Endpoint("")).resolves.toBe(false);
	});

	it("allows private endpoints outside Cap Cloud production", async () => {
		env.buildEnv.NEXT_PUBLIC_IS_CAP = undefined;
		await expect(isDisallowedS3Endpoint("http://localhost:9000")).resolves.toBe(
			false,
		);

		env.buildEnv.NEXT_PUBLIC_IS_CAP = "true";
		env.NODE_ENV = "development";
		await expect(isDisallowedS3Endpoint("http://10.0.0.5:9000")).resolves.toBe(
			false,
		);
	});
});

describe("publicOnlyS3Agents", () => {
	beforeEach(() => {
		env.buildEnv.NEXT_PUBLIC_IS_CAP = "true";
		env.NODE_ENV = "production";
	});

	it("returns public-only agents on Cap Cloud production", () => {
		const agents = publicOnlyS3Agents();
		expect(agents?.httpAgent).toBeInstanceOf(Agent);
		expect(agents?.httpsAgent).toBeInstanceOf(HttpsAgent);
	});

	it("keeps the SDK default handler elsewhere", () => {
		env.buildEnv.NEXT_PUBLIC_IS_CAP = undefined;
		expect(publicOnlyS3Agents()).toBeUndefined();
	});
});
