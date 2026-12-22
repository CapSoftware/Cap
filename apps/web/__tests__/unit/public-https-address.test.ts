import type { LookupAddress } from "node:dns";
import { describe, expect, it, vi } from "vitest";

vi.mock("server-only", () => ({}));

const dns = vi.hoisted(() => ({ answers: [] as LookupAddress[] }));

vi.mock("node:dns", async (original) => ({
	...(await original<typeof import("node:dns")>()),
	lookup: (
		_hostname: string,
		_options: unknown,
		callback: (error: Error | null, addresses: LookupAddress[]) => void,
	) => callback(null, dns.answers),
}));

const { isPublicAddress, publicOnlyLookup } = await import(
	"@/lib/public-https"
);

const resolve = (answers: LookupAddress[]) => {
	dns.answers = answers;
	return new Promise<{ error: Error | null; address: string }>((done) =>
		publicOnlyLookup("client.example", { all: false }, (error, address) =>
			done({ error, address: String(address) }),
		),
	);
};

describe("public HTTPS addresses", () => {
	it("refuses IPv6 addresses that carry a reserved IPv4 address", () => {
		for (const address of [
			"::7f00:1",
			"::127.0.0.1",
			"::10.0.0.5",
			"::169.254.169.254",
			"::ffff:127.0.0.1",
			"::ffff:10.0.0.1",
			"::ffff:7f00:1",
			"64:ff9b::a00:1",
			"64:ff9b::8.8.8.8",
			"2002:7f00:1::",
			"2002:808:808::1",
			"0:0:0:0:0:0:7f00:1",
		])
			expect(isPublicAddress(address), address).toBe(false);
	});

	it("allows public IPv6 and IPv4 addresses", () => {
		for (const address of [
			"2606:4700::1111",
			"2606:4700::6810:202f",
			"2a00:1450:4009:81f::200e",
			"::ffff:8.8.8.8",
			"8.8.8.8",
			"104.18.32.47",
		])
			expect(isPublicAddress(address), address).toBe(true);
	});

	it("refuses a DNS answer that points at an embedded private address", async () => {
		const refused = await resolve([{ address: "::127.0.0.1", family: 6 }]);
		expect(refused.error).toMatchObject({ code: "EACCES" });
		const mapped = await resolve([{ address: "::ffff:10.0.0.1", family: 6 }]);
		expect(mapped.error).toMatchObject({ code: "EACCES" });
		const allowed = await resolve([{ address: "2606:4700::1111", family: 6 }]);
		expect(allowed).toEqual({ error: null, address: "2606:4700::1111" });
	});
});
