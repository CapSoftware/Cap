import { createHmac, hkdfSync } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const SECRET = "test-secret-with-enough-entropy";

const env = vi.hoisted(() => ({
	NEXTAUTH_SECRET: "test-secret-with-enough-entropy",
	CAP_DERIVED_SERVER_SECRETS: false,
}));

vi.mock("@cap/env", () => ({ serverEnv: () => env }));
vi.mock("server-only", () => ({}));

import {
	createSsoLoginIntent,
	verifySsoLoginIntent,
} from "@cap/database/auth/sso-state";
import {
	deriveServerSecret,
	type ServerSecretPurpose,
	serverSecrets,
} from "@cap/database/server-secrets";
import {
	createCommentMediaUploadToken,
	verifyCommentMediaUploadToken,
} from "@cap/web-backend/src/Comments/CommentMediaToken";
import {
	createStorageObjectToken,
	verifyStorageObjectToken,
} from "@cap/web-backend/src/Storage/SignedObject";
import { hashKey, keyHashCandidates } from "@/lib/developer-key-hash";
import {
	createDeveloperUploadToken,
	verifyDeveloperUploadToken,
} from "@/lib/developer-upload-token";
import {
	decryptEditTranscriptObject,
	encryptEditTranscriptObject,
} from "@/lib/edit-transcript-storage";
import { signOgParams, verifyOgSignature } from "@/lib/og/signature";

const useDerived = (on: boolean) => {
	env.CAP_DERIVED_SERVER_SECRETS = on;
	process.env.CAP_DERIVED_SERVER_SECRETS = on ? "true" : "false";
};

describe("server secrets", () => {
	beforeEach(() => {
		process.env.NEXTAUTH_SECRET = SECRET;
		useDerived(false);
	});

	afterEach(() => {
		delete process.env.CAP_DERIVED_SERVER_SECRETS;
	});

	it("derives a separate HKDF-SHA256 key for each purpose", () => {
		const purposes: ServerSecretPurpose[] = [
			"developer-api-key",
			"storage-object-token",
			"comment-media-token",
		];
		const keys = purposes.map((purpose) => deriveServerSecret(SECRET, purpose));
		expect(new Set(keys.map((key) => key.toString("hex"))).size).toBe(3);
		expect(keys[0]).toEqual(
			Buffer.from(
				hkdfSync("sha256", SECRET, "", "cap:developer-api-key:v1", 32),
			),
		);
		expect(keys[0]?.toString("utf8")).not.toBe(SECRET);
	});

	it("signs with the original secret while the flag is off, and verifies with both", () => {
		const secrets = serverSecrets("storage-object-token");
		expect(secrets.sign).toBe(SECRET);
		expect(secrets.verify).toEqual([
			deriveServerSecret(SECRET, "storage-object-token"),
			SECRET,
		]);
		useDerived(true);
		expect(serverSecrets("storage-object-token").sign).toEqual(
			deriveServerSecret(SECRET, "storage-object-token"),
		);
	});

	it("keeps storage object tokens from before the switch working", () => {
		const legacy = createStorageObjectToken({ videoId: "v1", key: "k" });
		useDerived(true);
		const current = createStorageObjectToken({ videoId: "v1", key: "k" });
		expect(current.split(".")[1]).not.toBe(legacy.split(".")[1]);
		expect(verifyStorageObjectToken(legacy)?.key).toBe("k");
		expect(verifyStorageObjectToken(current)?.key).toBe("k");
		useDerived(false);
		expect(verifyStorageObjectToken(current)?.key).toBe("k");
		const [payload] = current.split(".");
		expect(verifyStorageObjectToken(`${payload}.forged`)).toBeNull();
	});

	it("keeps comment media tokens from before the switch working", () => {
		const claims = {
			userId: "u1",
			videoId: "v1",
			commentId: "c1",
			key: "u1/v1/comments/c1.mp4",
			thumbnailKey: null,
			contentType: "video/mp4",
			kind: "video" as const,
		};
		const legacy = createCommentMediaUploadToken(claims);
		useDerived(true);
		const current = createCommentMediaUploadToken(claims);
		expect(verifyCommentMediaUploadToken(legacy)?.commentId).toBe("c1");
		expect(verifyCommentMediaUploadToken(current)?.commentId).toBe("c1");
	});

	it("keeps OG image signatures from before the switch working", () => {
		const params = { title: "Pricing", tag: "Cap" };
		const legacy = signOgParams(params);
		expect(legacy).toBe(
			createHmac("sha256", SECRET)
				.update("Pricing\nCap\n")
				.digest("hex")
				.slice(0, 32),
		);
		useDerived(true);
		const current = signOgParams(params);
		expect(current).not.toBe(legacy);
		expect(verifyOgSignature(params, legacy)).toBe(true);
		expect(verifyOgSignature(params, current)).toBe(true);
		expect(verifyOgSignature({ title: "Other" }, current)).toBe(false);
	});

	it("keeps developer upload tokens from before the switch working", () => {
		const token = {
			appId: "app1",
			videoId: "vid1",
			expiresAt: Date.now() + 60_000,
			corsOrigin: null,
		};
		const legacy = createDeveloperUploadToken(token);
		useDerived(true);
		const current = createDeveloperUploadToken(token);
		expect(current).not.toBe(legacy);
		expect(verifyDeveloperUploadToken(legacy).ok).toBe(true);
		expect(verifyDeveloperUploadToken(current).ok).toBe(true);
	});

	it("decrypts transcript objects written before the switch", () => {
		const legacy = encryptEditTranscriptObject("before", "o1", "v1");
		useDerived(true);
		const current = encryptEditTranscriptObject("after", "o1", "v1");
		expect(decryptEditTranscriptObject(legacy, "o1", "v1")).toBe("before");
		expect(decryptEditTranscriptObject(current, "o1", "v1")).toBe("after");
		useDerived(false);
		expect(decryptEditTranscriptObject(current, "o1", "v1")).toBe("after");
		expect(decryptEditTranscriptObject(current, "o1", "v2")).toBeNull();
	});

	it("hashes developer keys as before while the flag is off and looks up both hashes", async () => {
		const key = "csk_example";
		const legacy = createHmac("sha256", SECRET).update(key).digest("hex");
		await expect(hashKey(key)).resolves.toBe(legacy);
		useDerived(true);
		const current = await hashKey(key);
		expect(current).not.toBe(legacy);
		await expect(keyHashCandidates(key)).resolves.toEqual([current, legacy]);
	});

	it.each([
		[false, true],
		[true, false],
	])(
		"verifies an SSO login intent issued before derived secrets changed from %j to %j",
		(before, after) => {
			const input = {
				organizationId: "org1",
				workosOrganizationId: "org_123",
				connectionId: "conn_123",
				actorId: null,
				returnTo: "/dashboard",
			};
			useDerived(before);
			const intent = createSsoLoginIntent(
				input,
				serverSecrets("sso-login-intent").sign,
			);
			useDerived(after);
			expect(
				verifySsoLoginIntent(intent, serverSecrets("sso-login-intent").verify)
					?.connectionId,
			).toBe("conn_123");
			expect(
				verifySsoLoginIntent(intent, deriveServerSecret(SECRET, "og-image")),
			).toBeNull();
		},
	);
});
