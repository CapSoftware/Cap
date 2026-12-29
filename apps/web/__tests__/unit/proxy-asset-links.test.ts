import { NextRequest } from "next/server";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { proxy } from "../../proxy";

const mocks = vi.hoisted(() => ({ isCap: "true" as string | undefined }));

vi.mock("@cap/database", () => ({
	db: () => {
		throw new Error("Database should not be reached for assetlinks.json");
	},
}));

vi.mock("@cap/database/schema", () => ({ organizations: {} }));

vi.mock("@cap/env", () => ({
	buildEnv: {
		get NEXT_PUBLIC_IS_CAP() {
			return mocks.isCap;
		},
	},
	serverEnv: () => ({
		WEB_URL: "https://cap.so",
		VERCEL_URL_HOST: undefined,
		VERCEL_BRANCH_URL_HOST: undefined,
		VERCEL_PROJECT_PRODUCTION_URL_HOST: undefined,
	}),
}));

const PATH = "/.well-known/assetlinks.json";

const send = (url: string) => proxy(new NextRequest(url));

const expectServed = async (url: string) => {
	const response = await send(url);
	expect(response.status).toBe(200);
	expect(response.headers.get("location")).toBeNull();
};

describe("the proxy and /.well-known/assetlinks.json", () => {
	beforeEach(() => {
		mocks.isCap = "true";
	});

	it("serves it on the main host without a redirect", () =>
		expectServed(`https://cap.so${PATH}`));

	it("serves it on a self-hosted deployment without a sign-in", async () => {
		mocks.isCap = undefined;
		await expectServed(`https://cap.example.com${PATH}`);
	});

	it("still sends other paths beside it to /login on a self-hosted deployment", async () => {
		mocks.isCap = undefined;
		const response = await send(
			"https://cap.example.com/.well-known/assetlinks.json.bak",
		);
		expect(response.status).toBe(307);
		expect(response.headers.get("location")).toBe(
			"https://cap.example.com/login",
		);
	});

	it("is not served on a custom domain, which redirects to the main host", async () => {
		const response = await send(`https://videos.acme.test${PATH}`);
		expect(response.status).toBe(307);
		expect(response.headers.get("location")).toBe(`https://cap.so${PATH}`);
	});
});
