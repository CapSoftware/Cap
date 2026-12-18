import { createVerify, generateKeyPairSync } from "node:crypto";
import { describe, expect, it } from "vitest";

import {
	cloudFrontExpiresAt,
	cloudFrontSigningAlgorithm,
	createCloudFrontSignedPrefixSigner,
	createCloudFrontSignedUrl,
	getCloudFrontObjectUrl,
	isCloudFrontSignedUrl,
} from "../../../../packages/web-backend/src/S3Buckets/cloudfront-signed-url";

const { privateKey, publicKey } = generateKeyPairSync("rsa", {
	modulusLength: 2048,
	privateKeyEncoding: { type: "pkcs1", format: "pem" },
	publicKeyEncoding: { type: "spki", format: "pem" },
});

const bucketUrl = "https://cdn.example.com";

const sign = (key: string, expiresAt = 1_900_000_000) =>
	createCloudFrontSignedUrl({
		bucketUrl,
		key,
		keyPairId: "K2JCJMDEHXQW5F",
		privateKey,
		expiresAt,
	});

const decodePolicy = (signedUrl: string) => {
	const encoded = new URL(signedUrl).searchParams.get("Policy") ?? "";
	const base64 = encoded
		.replace(/-/g, "+")
		.replace(/_/g, "=")
		.replace(/~/g, "/");
	return JSON.parse(Buffer.from(base64, "base64").toString("utf8")) as {
		Statement: { Resource: string }[];
	};
};

const resourceOf = (signedUrl: string) =>
	decodePolicy(signedUrl).Statement[0]?.Resource;

const baseOf = (signedUrl: string) =>
	signedUrl.slice(0, signedUrl.indexOf("?"));

describe("createCloudFrontSignedUrl", () => {
	it("signs ordinary keys for the exact object URL", () => {
		const signedUrl = sign("user/video/result.mp4");

		expect(resourceOf(signedUrl)).toBe(
			"https://cdn.example.com/user/video/result.mp4",
		);
		expect(baseOf(signedUrl)).toBe(resourceOf(signedUrl));
	});

	it("does not leave CloudFront wildcards in the policy resource", () => {
		for (const key of [
			"user/video/*",
			"user/video/?",
			"user/video/*.mp4",
			"user/video/a?b/*",
		]) {
			const signedUrl = sign(key);
			const resource = resourceOf(signedUrl) ?? "";

			expect(resource).not.toMatch(/[*?]/);
			expect(baseOf(signedUrl)).toBe(resource);
		}
	});

	it("percent-encodes wildcard and reserved characters per path segment", () => {
		expect(getCloudFrontObjectUrl(bucketUrl, "user/video/a*b?c d#e%f")).toBe(
			"https://cdn.example.com/user/video/a%2Ab%3Fc%20d%23e%25f",
		);
		expect(getCloudFrontObjectUrl(bucketUrl, "user/video/(1)!'.mp4")).toBe(
			"https://cdn.example.com/user/video/%281%29%21%27.mp4",
		);
	});

	it("keeps the returned URL aligned with the signed resource for encoded keys", () => {
		const signedUrl = sign("user/video/my clip (1).mp4");

		expect(resourceOf(signedUrl)).toBe(
			"https://cdn.example.com/user/video/my%20clip%20%281%29.mp4",
		);
		expect(baseOf(signedUrl)).toBe(resourceOf(signedUrl));
	});

	it("gives the same URL for the same key and expiry, and another for a later expiry", () => {
		const signedUrl = sign("user/video/result.mp4");

		expect(sign("user/video/result.mp4")).toBe(signedUrl);
		expect(sign("user/video/result.mp4", 1_900_000_001)).not.toBe(signedUrl);
		expect(sign("user/video/other.mp4")).not.toBe(signedUrl);
	});
});

describe("isCloudFrontSignedUrl", () => {
	it("recognises what the signer returns and nothing else", () => {
		expect(isCloudFrontSignedUrl(sign("user/video/result.mp4"))).toBe(true);
		expect(
			isCloudFrontSignedUrl(
				"https://bucket.s3.us-east-1.amazonaws.com/user/video/result.mp4?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Expires=64800&X-Amz-Signature=abc",
			),
		).toBe(false);
		expect(isCloudFrontSignedUrl("https://cdn.example.com/a.mp4")).toBe(false);
		expect(isCloudFrontSignedUrl("not a url")).toBe(false);
	});
});

describe("cloudFrontExpiresAt", () => {
	const now = 1_794_500_000_999;

	it("counts from now when no signing date is given", () => {
		expect(cloudFrontExpiresAt(undefined, now)).toBe(1_794_503_600);
		expect(cloudFrontExpiresAt({}, now)).toBe(1_794_503_600);
		expect(cloudFrontExpiresAt({ expiresIn: 43_200 }, now)).toBe(
			Math.floor((now + 43_200 * 1000) / 1000),
		);
	});

	it("counts from the signing date when one is given", () => {
		const signingDate = new Date("2026-11-12T12:00:00.000Z");
		const expected = signingDate.getTime() / 1000 + 600;

		expect(cloudFrontExpiresAt({ signingDate, expiresIn: 600 }, now)).toBe(
			expected,
		);
		expect(
			cloudFrontExpiresAt(
				{ signingDate: signingDate.toISOString(), expiresIn: 600 },
				now,
			),
		).toBe(expected);
		expect(
			cloudFrontExpiresAt(
				{ signingDate: signingDate.getTime() / 1000, expiresIn: 600 },
				now,
			),
		).toBe(expected);
		expect(
			cloudFrontExpiresAt(
				{ signingDate: String(signingDate.getTime() / 1000), expiresIn: 600 },
				now,
			),
		).toBe(expected);
	});

	it("counts from now when the signing date cannot be read", () => {
		expect(
			cloudFrontExpiresAt({ signingDate: "not a date", expiresIn: 600 }, now),
		).toBe(Math.floor((now + 600_000) / 1000));
		expect(
			cloudFrontExpiresAt(
				{ signingDate: new Date(Number.NaN), expiresIn: 600 },
				now,
			),
		).toBe(Math.floor((now + 600_000) / 1000));
	});
});

describe("CloudFront signing algorithm", () => {
	const signWith = (algorithm?: "SHA256") =>
		new URL(
			createCloudFrontSignedUrl({
				bucketUrl,
				key: "user/video/result.mp4",
				keyPairId: "K2JCJMDEHXQW5F",
				privateKey,
				expiresAt: 1_900_000_000,
				algorithm,
			}),
		);

	const verifies = (signed: URL, algorithm: string) => {
		const policy = Buffer.from(
			(signed.searchParams.get("Policy") ?? "")
				.replace(/-/g, "+")
				.replace(/_/g, "=")
				.replace(/~/g, "/"),
			"base64",
		);
		const signature = Buffer.from(
			(signed.searchParams.get("Signature") ?? "")
				.replace(/-/g, "+")
				.replace(/_/g, "=")
				.replace(/~/g, "/"),
			"base64",
		);
		return createVerify(algorithm).update(policy).verify(publicKey, signature);
	};

	it("reads the flag as SHA256 only when it is 1", () => {
		expect(cloudFrontSigningAlgorithm("1")).toBe("SHA256");
		expect(cloudFrontSigningAlgorithm(" 1 ")).toBe("SHA256");
		for (const value of [undefined, "", "0", "true", "SHA256"]) {
			expect(cloudFrontSigningAlgorithm(value)).toBeUndefined();
		}
	});

	it("signs with SHA-1 and no Hash-Algorithm parameter by default", () => {
		const signed = signWith();

		expect(signed.searchParams.has("Hash-Algorithm")).toBe(false);
		expect(verifies(signed, "RSA-SHA1")).toBe(true);
	});

	it("signs with SHA-256 and names it in the URL when asked", () => {
		const signed = signWith("SHA256");

		expect(signed.searchParams.get("Hash-Algorithm")).toBe("SHA256");
		expect(verifies(signed, "RSA-SHA256")).toBe(true);
		expect(verifies(signed, "RSA-SHA1")).toBe(false);
		expect(signed.searchParams.get("Policy")).toBe(
			signWith().searchParams.get("Policy"),
		);
	});
});

describe("createCloudFrontSignedPrefixSigner", () => {
	const verifies = (signed: URL, algorithm: string) => {
		const policy = Buffer.from(
			(signed.searchParams.get("Policy") ?? "")
				.replace(/-/g, "+")
				.replace(/_/g, "=")
				.replace(/~/g, "/"),
			"base64",
		);
		const signature = Buffer.from(
			(signed.searchParams.get("Signature") ?? "")
				.replace(/-/g, "+")
				.replace(/_/g, "=")
				.replace(/~/g, "/"),
			"base64",
		);
		return createVerify(algorithm).update(policy).verify(publicKey, signature);
	};

	it.each([undefined, "SHA256"] as const)(
		"matches per-object URLs apart from Policy and Signature (algorithm=%s)",
		(algorithm) => {
			const prefix = "user/video/segments/video/";
			const key = `${prefix}segment_001.m4s`;
			const signPrefix = createCloudFrontSignedPrefixSigner({
				bucketUrl,
				keyPrefix: prefix,
				keyPairId: "K2JCJMDEHXQW5F",
				privateKey,
				expiresAt: 1_900_000_000,
				algorithm,
			});
			const prefixUrl = new URL(signPrefix(key));
			const objectUrl = new URL(
				createCloudFrontSignedUrl({
					bucketUrl,
					key,
					keyPairId: "K2JCJMDEHXQW5F",
					privateKey,
					expiresAt: 1_900_000_000,
					algorithm,
				}),
			);

			expect(isCloudFrontSignedUrl(prefixUrl.toString())).toBe(true);
			expect(resourceOf(prefixUrl.toString())).toBe(`${bucketUrl}/${prefix}*`);
			expect(
				verifies(prefixUrl, algorithm === "SHA256" ? "RSA-SHA256" : "RSA-SHA1"),
			).toBe(true);

			for (const url of [prefixUrl, objectUrl]) {
				url.searchParams.delete("Policy");
				url.searchParams.delete("Signature");
			}
			expect(prefixUrl.toString()).toBe(objectUrl.toString());

			const secondUrl = new URL(signPrefix(`${prefix}segment_002.m4s`));
			expect(secondUrl.searchParams.get("Policy")).toBe(
				new URL(signPrefix(key)).searchParams.get("Policy"),
			);
			expect(secondUrl.searchParams.get("Signature")).toBe(
				new URL(signPrefix(key)).searchParams.get("Signature"),
			);
		},
	);

	it("percent-encodes wildcard characters inside the prefix before appending *", () => {
		const prefix = "user*/vid?1/segments/video/";
		const signPrefix = createCloudFrontSignedPrefixSigner({
			bucketUrl,
			keyPrefix: prefix,
			keyPairId: "K2JCJMDEHXQW5F",
			privateKey,
			expiresAt: 1_900_000_000,
		});
		const signedUrl = signPrefix(`${prefix}init.mp4`);
		expect(resourceOf(signedUrl)).toBe(
			`${bucketUrl}/user%2A/vid%3F1/segments/video/*`,
		);
		expect(baseOf(signedUrl)).toBe(
			`${bucketUrl}/user%2A/vid%3F1/segments/video/init.mp4`,
		);
	});

	it("rejects invalid prefixes, parent keys, and nested remainders", () => {
		for (const badPrefix of ["", "user/video/segments/video"]) {
			expect(() =>
				createCloudFrontSignedPrefixSigner({
					bucketUrl,
					keyPrefix: badPrefix,
					keyPairId: "K2JCJMDEHXQW5F",
					privateKey,
					expiresAt: 1_900_000_000,
				}),
			).toThrow();
		}
		const signPrefix = createCloudFrontSignedPrefixSigner({
			bucketUrl,
			keyPrefix: "user/video/segments/video/",
			keyPairId: "K2JCJMDEHXQW5F",
			privateKey,
			expiresAt: 1_900_000_000,
		});
		for (const badKey of [
			"user/video/segments/video/",
			"user/video/segments/manifest.json",
			"user/video/result.mp4",
			"user/video/segments/video/nested/segment_001.m4s",
		]) {
			expect(() => signPrefix(badKey)).toThrow();
		}
	});
});
