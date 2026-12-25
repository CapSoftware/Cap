import type { LookupAddress } from "node:dns";
import type { Agent } from "node:http";
import type { LookupFunction } from "node:net";
import {
	defaultBucketS3ConnectionPool,
	s3ConnectionPool,
} from "@cap/web-backend/src/S3Buckets/S3ConnectionPool";
import { Effect } from "effect";
import { afterEach, expect, it, vi } from "vitest";

const config = vi.hoisted(() => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: "true" },
	answers: [] as LookupAddress[],
}));
vi.mock("@cap/env", () => ({
	buildEnv: config.buildEnv,
	NODE_ENV: "production",
}));
vi.mock("node:dns", async (original) => ({
	...(await original<typeof import("node:dns")>()),
	lookup: (
		_host: string,
		_options: unknown,
		callback: (error: null, addresses: LookupAddress[]) => void,
	) => callback(null, config.answers),
}));

afterEach(() => {
	config.buildEnv.NEXT_PUBLIC_IS_CAP = "true";
	config.answers = [];
});

const resolver = (agent: Agent) =>
	(agent as Agent & { options: { lookup?: LookupFunction } }).options.lookup;

const resolve = (lookup: LookupFunction, addresses: LookupAddress[]) => {
	config.answers = addresses;
	return new Promise((resolve, reject) => {
		lookup("bucket.example.com", { all: true }, (error, result) => {
			if (error) reject(error);
			else resolve(result);
		});
	});
};

it("checks addresses for customer buckets on Cap Cloud", async () => {
	await Effect.runPromise(
		Effect.scoped(
			Effect.gen(function* () {
				config.buildEnv.NEXT_PUBLIC_IS_CAP = "true";
				const cloud = yield* s3ConnectionPool;
				const managed = yield* defaultBucketS3ConnectionPool;
				config.buildEnv.NEXT_PUBLIC_IS_CAP = "false";
				const selfHosted = yield* s3ConnectionPool;
				const publicAddress = { family: 4, address: "8.8.8.8" };
				const privateAddress = { family: 4, address: "10.0.0.1" };
				for (const protocol of ["httpAgent", "httpsAgent"] as const) {
					expect(resolver(managed[protocol])).toBeUndefined();
					expect(resolver(selfHosted[protocol])).toBeUndefined();
					const lookup = resolver(cloud[protocol]);
					if (!lookup) throw new Error("Missing customer bucket resolver");
					yield* Effect.promise(async () => {
						await expect(resolve(lookup, [publicAddress])).resolves.toEqual([
							publicAddress,
						]);
						await expect(
							resolve(lookup, [publicAddress, privateAddress]),
						).rejects.toMatchObject({ code: "ECONNREFUSED" });
					});
				}
			}),
		),
	);
});
