import {
	BucketAlreadyExists,
	BucketAlreadyOwnedByYou,
	CreateBucketCommand,
	GetBucketPolicyCommand,
	type S3Client,
} from "@aws-sdk/client-s3";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
	createS3Bucket,
	isLegacyCapPublicPolicyStatement,
	warnIfLegacyBucketPolicy,
} from "../../instrumentation.node";

vi.mock("@cap/env", () => ({
	serverEnv: () => ({
		CAP_AWS_BUCKET: "cap",
		S3_INTERNAL_ENDPOINT: "http://localhost:9000",
		CAP_AWS_REGION: "us-east-1",
		CAP_AWS_ACCESS_KEY: "minioadmin",
		CAP_AWS_SECRET_KEY: "minioadmin",
		S3_PATH_STYLE: "true",
	}),
	buildEnv: {
		NEXT_PUBLIC_DOCKER_BUILD: "false",
	},
}));

describe("isLegacyCapPublicPolicyStatement", () => {
	it("identifies the legacy Cap anonymous public-read statement", () => {
		const statement = {
			Effect: "Allow",
			Principal: "*",
			Action: ["s3:GetObject"],
			Resource: ["arn:aws:s3:::cap/*"],
		};
		expect(isLegacyCapPublicPolicyStatement(statement, "cap")).toBe(true);
	});

	it("identifies legacy statement with string action and resource", () => {
		const statement = {
			Effect: "Allow",
			Principal: "*",
			Action: "s3:GetObject",
			Resource: "arn:aws:s3:::cap/*",
		};
		expect(isLegacyCapPublicPolicyStatement(statement, "cap")).toBe(true);
	});

	it("identifies legacy statement with AWS wildcard principal object", () => {
		const statement = {
			Effect: "Allow",
			Principal: { AWS: "*" },
			Action: ["s3:GetObject"],
			Resource: ["arn:aws:s3:::cap/*"],
		};
		expect(isLegacyCapPublicPolicyStatement(statement, "cap")).toBe(true);
	});

	it("identifies legacy statement with MinIO single-element AWS wildcard array", () => {
		const statement = {
			Effect: "Allow",
			Principal: { AWS: ["*"] },
			Action: ["s3:GetObject"],
			Resource: ["arn:aws:s3:::cap/*"],
		};
		expect(isLegacyCapPublicPolicyStatement(statement, "cap")).toBe(true);
	});

	it("rejects AWS principal arrays with multiple entries", () => {
		const statement = {
			Effect: "Allow",
			Principal: { AWS: ["*", "arn:aws:iam::123456789012:root"] },
			Action: ["s3:GetObject"],
			Resource: ["arn:aws:s3:::cap/*"],
		};
		expect(isLegacyCapPublicPolicyStatement(statement, "cap")).toBe(false);
	});

	it("rejects statements with extra Principal keys", () => {
		const statement = {
			Effect: "Allow",
			Principal: { AWS: ["*"], Service: "cloudfront.amazonaws.com" },
			Action: ["s3:GetObject"],
			Resource: ["arn:aws:s3:::cap/*"],
		};
		expect(isLegacyCapPublicPolicyStatement(statement, "cap")).toBe(false);
	});

	it("rejects statements with NotPrincipal, NotAction, or NotResource", () => {
		expect(
			isLegacyCapPublicPolicyStatement(
				{
					Effect: "Allow",
					Principal: "*",
					NotPrincipal: { AWS: "arn:aws:iam::123456789012:root" },
					Action: ["s3:GetObject"],
					Resource: ["arn:aws:s3:::cap/*"],
				},
				"cap",
			),
		).toBe(false);
		expect(
			isLegacyCapPublicPolicyStatement(
				{
					Effect: "Allow",
					Principal: "*",
					Action: ["s3:GetObject"],
					NotAction: ["s3:DeleteObject"],
					Resource: ["arn:aws:s3:::cap/*"],
				},
				"cap",
			),
		).toBe(false);
		expect(
			isLegacyCapPublicPolicyStatement(
				{
					Effect: "Allow",
					Principal: "*",
					Action: ["s3:GetObject"],
					Resource: ["arn:aws:s3:::cap/*"],
					NotResource: ["arn:aws:s3:::cap/private/*"],
				},
				"cap",
			),
		).toBe(false);
	});

	it("rejects statements with Effect Deny", () => {
		const statement = {
			Effect: "Deny",
			Principal: "*",
			Action: ["s3:GetObject"],
			Resource: ["arn:aws:s3:::cap/*"],
		};
		expect(isLegacyCapPublicPolicyStatement(statement, "cap")).toBe(false);
	});

	it("rejects statements with specific principal", () => {
		const statement = {
			Effect: "Allow",
			Principal: { AWS: "arn:aws:iam::123456789012:root" },
			Action: ["s3:GetObject"],
			Resource: ["arn:aws:s3:::cap/*"],
		};
		expect(isLegacyCapPublicPolicyStatement(statement, "cap")).toBe(false);
	});

	it("rejects statements with broader or different actions", () => {
		const statement = {
			Effect: "Allow",
			Principal: "*",
			Action: ["s3:GetObject", "s3:PutObject"],
			Resource: ["arn:aws:s3:::cap/*"],
		};
		expect(isLegacyCapPublicPolicyStatement(statement, "cap")).toBe(false);
	});

	it("rejects statements targeting a different bucket or prefix", () => {
		const statement = {
			Effect: "Allow",
			Principal: "*",
			Action: ["s3:GetObject"],
			Resource: ["arn:aws:s3:::other-bucket/*"],
		};
		expect(isLegacyCapPublicPolicyStatement(statement, "cap")).toBe(false);
	});

	it("rejects statements with Condition (custom access rule)", () => {
		const statement = {
			Effect: "Allow",
			Principal: "*",
			Action: ["s3:GetObject"],
			Resource: ["arn:aws:s3:::cap/*"],
			Condition: {
				StringEquals: { "aws:sourceVpce": "vpce-1a2b3c4d" },
			},
		};
		expect(isLegacyCapPublicPolicyStatement(statement, "cap")).toBe(false);
	});
});

describe("warnIfLegacyBucketPolicy", () => {
	const mockSend = vi.fn();
	const client = { send: mockSend } as unknown as S3Client;

	beforeEach(() => {
		mockSend.mockReset();
		vi.restoreAllMocks();
	});

	it("leaves legacy policy untouched and prints the mc command note with link impact", async () => {
		const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
		mockSend.mockImplementation(async (command) => {
			if (command instanceof GetBucketPolicyCommand) {
				return {
					Policy: JSON.stringify({
						Version: "2012-10-17",
						Statement: [
							{
								Effect: "Allow",
								Principal: "*",
								Action: ["s3:GetObject"],
								Resource: ["arn:aws:s3:::cap/*"],
							},
						],
					}),
				};
			}
			throw new Error(`Unexpected command: ${command.constructor.name}`);
		});

		await warnIfLegacyBucketPolicy(client, "cap");

		expect(mockSend).toHaveBeenCalledTimes(1);
		expect(mockSend.mock.calls[0]?.[0]).toBeInstanceOf(GetBucketPolicyCommand);
		expect(warnSpy).toHaveBeenCalledTimes(1);
		const message = String(warnSpy.mock.calls[0]?.[0]);
		expect(message).toContain("mc anonymous set none <alias>/cap");
		expect(message).toContain("share links and playback keep working");
		expect(message).toContain(
			"direct links to files in the bucket stop working",
		);
	});

	it("warns for MinIO single-element AWS wildcard array without modifying policy", async () => {
		const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
		mockSend.mockImplementation(async (command) => {
			if (command instanceof GetBucketPolicyCommand) {
				return {
					Policy: JSON.stringify({
						Version: "2012-10-17",
						Statement: [
							{
								Effect: "Allow",
								Principal: { AWS: ["*"] },
								Action: ["s3:GetObject"],
								Resource: ["arn:aws:s3:::cap/*"],
							},
						],
					}),
				};
			}
			throw new Error(`Unexpected command: ${command.constructor.name}`);
		});

		await warnIfLegacyBucketPolicy(client, "cap");

		expect(mockSend).toHaveBeenCalledTimes(1);
		expect(mockSend.mock.calls[0]?.[0]).toBeInstanceOf(GetBucketPolicyCommand);
		expect(warnSpy).toHaveBeenCalledTimes(1);
		expect(String(warnSpy.mock.calls[0]?.[0])).toContain(
			"mc anonymous set none <alias>/cap",
		);
	});

	it("does not warn when no legacy public statement is present", async () => {
		const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
		const customStatement = {
			Effect: "Allow",
			Principal: { AWS: "arn:aws:iam::123456789012:role/BackupRole" },
			Action: ["s3:GetObject"],
			Resource: ["arn:aws:s3:::cap/*"],
		};

		mockSend.mockImplementation(async (command) => {
			if (command instanceof GetBucketPolicyCommand) {
				return {
					Policy: JSON.stringify({
						Version: "2012-10-17",
						Statement: [customStatement],
					}),
				};
			}
			throw new Error(`Unexpected command: ${command.constructor.name}`);
		});

		await warnIfLegacyBucketPolicy(client, "cap");

		expect(mockSend).toHaveBeenCalledTimes(1);
		expect(mockSend.mock.calls[0]?.[0]).toBeInstanceOf(GetBucketPolicyCommand);
		expect(warnSpy).not.toHaveBeenCalled();
	});

	it("ignores NoSuchBucketPolicy gracefully", async () => {
		const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
		mockSend.mockImplementation(async (command) => {
			if (command instanceof GetBucketPolicyCommand) {
				const error = new Error("The bucket policy does not exist");
				error.name = "NoSuchBucketPolicy";
				throw error;
			}
			throw new Error(`Unexpected command: ${command.constructor.name}`);
		});

		await expect(
			warnIfLegacyBucketPolicy(client, "cap"),
		).resolves.toBeUndefined();
		expect(mockSend).toHaveBeenCalledTimes(1);
		expect(warnSpy).not.toHaveBeenCalled();
	});
});

describe("createS3Bucket", () => {
	const mockSend = vi.fn();
	const client = { send: mockSend } as unknown as S3Client;

	beforeEach(() => {
		mockSend.mockReset();
		vi.restoreAllMocks();
	});

	it("creates a new bucket without applying or inspecting a public read policy", async () => {
		mockSend.mockImplementation(async (command) => {
			if (command instanceof CreateBucketCommand) {
				return {};
			}
			throw new Error(`Unexpected command: ${command.constructor.name}`);
		});

		await createS3Bucket(client);

		expect(mockSend).toHaveBeenCalledTimes(1);
		expect(mockSend.mock.calls[0]?.[0]).toBeInstanceOf(CreateBucketCommand);
	});

	it("handles existing bucket when CreateBucket throws BucketAlreadyOwnedByYou", async () => {
		mockSend.mockImplementation(async (command) => {
			if (command instanceof CreateBucketCommand) {
				throw new BucketAlreadyOwnedByYou({
					$metadata: {},
					message: "Bucket already owned by you",
				});
			}
			if (command instanceof GetBucketPolicyCommand) {
				const error = new Error("The bucket policy does not exist");
				error.name = "NoSuchBucketPolicy";
				throw error;
			}
			throw new Error(`Unexpected command: ${command.constructor.name}`);
		});

		await createS3Bucket(client);

		expect(mockSend).toHaveBeenCalledTimes(2);
		expect(mockSend.mock.calls[0]?.[0]).toBeInstanceOf(CreateBucketCommand);
		expect(mockSend.mock.calls[1]?.[0]).toBeInstanceOf(GetBucketPolicyCommand);
	});

	it("handles existing bucket when CreateBucket throws BucketAlreadyExists", async () => {
		mockSend.mockImplementation(async (command) => {
			if (command instanceof CreateBucketCommand) {
				throw new BucketAlreadyExists({
					$metadata: {},
					message: "Bucket already exists",
				});
			}
			if (command instanceof GetBucketPolicyCommand) {
				const error = new Error("The bucket policy does not exist");
				error.name = "NoSuchBucketPolicy";
				throw error;
			}
			throw new Error(`Unexpected command: ${command.constructor.name}`);
		});

		await createS3Bucket(client);

		expect(mockSend).toHaveBeenCalledTimes(2);
		expect(mockSend.mock.calls[0]?.[0]).toBeInstanceOf(CreateBucketCommand);
		expect(mockSend.mock.calls[1]?.[0]).toBeInstanceOf(GetBucketPolicyCommand);
	});
});
