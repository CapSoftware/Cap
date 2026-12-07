import { beforeEach, describe, expect, it, vi } from "vitest";

const env = vi.hoisted(() => ({
	DATABASE_ENCRYPTION_KEY: "22".repeat(32) as string | undefined,
	CAP_ENCRYPT_ACCOUNT_TOKENS: false,
}));
vi.mock("@cap/env", () => ({ serverEnv: () => env }));

import {
	openAccountToken,
	sealAccountToken,
} from "@cap/database/auth/account-tokens";

const refreshToken = "1//0example-refresh-token";

describe("account tokens", () => {
	beforeEach(() => {
		env.DATABASE_ENCRYPTION_KEY = "22".repeat(32);
		env.CAP_ENCRYPT_ACCOUNT_TOKENS = false;
	});

	it("stores tokens as given while the flag is off", async () => {
		await expect(sealAccountToken(refreshToken)).resolves.toBe(refreshToken);
	});

	it("stores tokens as given when no encryption key is configured", async () => {
		env.CAP_ENCRYPT_ACCOUNT_TOKENS = true;
		env.DATABASE_ENCRYPTION_KEY = undefined;
		await expect(sealAccountToken(refreshToken)).resolves.toBe(refreshToken);
	});

	it("encrypts tokens while the flag is on and reads them back", async () => {
		env.CAP_ENCRYPT_ACCOUNT_TOKENS = true;
		const sealed = await sealAccountToken(refreshToken);
		expect(sealed).toMatch(/^enc:v1:/);
		expect(sealed).not.toContain(refreshToken);
		await expect(openAccountToken(sealed)).resolves.toBe(refreshToken);
	});

	it("reads encrypted tokens after the flag is turned off", async () => {
		env.CAP_ENCRYPT_ACCOUNT_TOKENS = true;
		const sealed = await sealAccountToken(refreshToken);
		env.CAP_ENCRYPT_ACCOUNT_TOKENS = false;
		await expect(openAccountToken(sealed)).resolves.toBe(refreshToken);
	});

	it("reads plain tokens while the flag is on", async () => {
		env.CAP_ENCRYPT_ACCOUNT_TOKENS = true;
		await expect(openAccountToken(refreshToken)).resolves.toBe(refreshToken);
	});

	it("reads tokens stored before encryption", async () => {
		await expect(openAccountToken(refreshToken)).resolves.toBe(refreshToken);
		await expect(openAccountToken(null)).resolves.toBeNull();
	});

	it("leaves missing tokens missing", async () => {
		env.CAP_ENCRYPT_ACCOUNT_TOKENS = true;
		await expect(sealAccountToken(undefined)).resolves.toBeUndefined();
		await expect(sealAccountToken(null)).resolves.toBeNull();
	});
});
