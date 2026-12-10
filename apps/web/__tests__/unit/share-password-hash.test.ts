import { afterEach, describe, expect, it, vi } from "vitest";

const env = vi.hoisted(() => ({
	DATABASE_ENCRYPTION_KEY: "11".repeat(32),
	CAP_STRONGER_PASSWORD_HASHES: false,
}));
vi.mock("@cap/env", () => ({ serverEnv: () => env }));

import {
	decrypt,
	encrypt,
	hashPassword,
	verifyPassword,
} from "@cap/database/crypto";

afterEach(() => {
	vi.restoreAllMocks();
	env.CAP_STRONGER_PASSWORD_HASHES = false;
	env.DATABASE_ENCRYPTION_KEY = "11".repeat(32);
});

describe("share password hashes", () => {
	it("writes the existing format while the flag is off", async () => {
		const stored = await hashPassword("open sesame");
		expect(Buffer.from(stored, "base64")).toHaveLength(48);
		await expect(verifyPassword(stored, "open sesame")).resolves.toBe(true);
		await expect(verifyPassword(stored, "wrong")).resolves.toBe(false);
	});

	it("writes PBKDF2-SHA256 at 600,000 iterations while the flag is on", async () => {
		env.CAP_STRONGER_PASSWORD_HASHES = true;
		const stored = await hashPassword("open sesame");
		expect(stored).toMatch(/^pbkdf2-sha256\$600000\$[A-Za-z0-9+/=]{24}\$/);
		await expect(verifyPassword(stored, "open sesame")).resolves.toBe(true);
		await expect(verifyPassword(stored, "wrong")).resolves.toBe(false);
	});

	it("keeps verifying hashes written before the flag, and after it is turned off", async () => {
		const legacy = await hashPassword("open sesame");
		env.CAP_STRONGER_PASSWORD_HASHES = true;
		const current = await hashPassword("open sesame");
		await expect(verifyPassword(legacy, "open sesame")).resolves.toBe(true);
		env.CAP_STRONGER_PASSWORD_HASHES = false;
		await expect(verifyPassword(current, "open sesame")).resolves.toBe(true);
	});

	it("rejects malformed stored hashes", async () => {
		env.CAP_STRONGER_PASSWORD_HASHES = true;
		const stored = await hashPassword("open sesame");
		const [, iterations, salt, hash] = stored.split("$");
		await expect(
			verifyPassword(`pbkdf2-sha256$${iterations}$${salt}`, "open sesame"),
		).resolves.toBe(false);
		await expect(
			verifyPassword(`pbkdf2-sha256$0$${salt}$${hash}`, "open sesame"),
		).resolves.toBe(false);
		await expect(
			verifyPassword(`${stored}$extra`, "open sesame"),
		).resolves.toBe(false);
	});
});

describe("database encryption key length", () => {
	it("keeps accepting a 16 byte key and warns once", async () => {
		const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
		env.DATABASE_ENCRYPTION_KEY = "22".repeat(16);
		const stored = await encrypt("value");
		await expect(decrypt(stored)).resolves.toBe("value");
		await encrypt("again");
		expect(warn).toHaveBeenCalledTimes(1);
		expect(String(warn.mock.calls[0]?.[0])).toContain("32 byte key");
	});
});
