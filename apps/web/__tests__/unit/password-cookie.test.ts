import { ResponseCookies } from "next/dist/compiled/@edge-runtime/cookies";
import { beforeEach, describe, expect, it, vi } from "vitest";

const response = vi.hoisted(() => ({ headers: new Headers() }));

vi.mock("server-only", () => ({}));
vi.mock("@cap/database/crypto", () => ({
	encrypt: async (value: string) => value,
	decrypt: async (value: string) => value,
}));
vi.mock("next/headers", () => ({
	cookies: async () => {
		const jar = new ResponseCookies(response.headers);
		return { get: () => undefined, set: jar.set.bind(jar) };
	},
}));

beforeEach(() => {
	response.headers = new Headers();
});

describe("setVerifiedPasswordCookie", () => {
	it("issues a cookie browsers accept and send inside a cross-site embed iframe", async () => {
		const { setVerifiedPasswordCookie } = await import("@/lib/password-cookie");

		await setVerifiedPasswordCookie("hash-1");

		const setCookie = response.headers.get("set-cookie") ?? "";
		expect(setCookie).toMatch(/^x-cap-password=/);
		expect(setCookie).toMatch(/; SameSite=none/i);
		expect(setCookie).toMatch(/; Secure/);
		expect(setCookie).toMatch(/; HttpOnly/);
	});
});
