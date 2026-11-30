import { MySqlDialect } from "drizzle-orm/mysql-core";
import type { SQL } from "drizzle-orm/sql";
import { beforeEach, describe, expect, it, vi } from "vitest";

type Row = {
	token: string;
	provider: "apns" | "fcm";
	environment: "sandbox" | "production" | null;
};

const mocks = vi.hoisted(() => ({
	apnsConfig: null as unknown,
	fcmConfig: null as unknown,
	tokens: [] as Row[],
	tokenReads: 0,
	claimAttempts: [] as string[],
	apnsResults: new Map<string, string>(),
	fcmResults: new Map<string, string>(),
	apnsSent: [] as { config: unknown; targets: unknown; message: unknown }[],
	fcmSent: [] as {
		config: unknown;
		installationIds: unknown;
		message: unknown;
	}[],
	deleted: [] as { table: unknown; condition: unknown }[],
}));

vi.mock("server-only", () => ({}));
vi.mock("next/server", () => ({
	after: () => {
		throw new Error("outside request scope");
	},
}));
vi.mock("@/lib/apns", () => ({
	apnsConfig: () => mocks.apnsConfig,
	sendPushes: async (config: unknown, targets: unknown, message: unknown) => {
		mocks.apnsSent.push({ config, targets, message });
		return mocks.apnsResults;
	},
}));
vi.mock("@/lib/fcm", () => ({
	fcmConfig: () => mocks.fcmConfig,
	sendFcmPushes: async (
		config: unknown,
		installationIds: unknown,
		message: unknown,
	) => {
		mocks.fcmSent.push({ config, installationIds, message });
		return mocks.fcmResults;
	},
}));
vi.mock("@cap/database", async () => {
	const schema = await import("@cap/database/schema");
	return {
		db: () => ({
			select: () => {
				let table: unknown;
				const query = {
					from: (value: unknown) => {
						table = value;
						return query;
					},
					innerJoin: () => query,
					where: () => query,
					orderBy: () => query,
					limit: async () => {
						if (table === schema.mobilePushTokens) {
							mocks.tokenReads += 1;
							return mocks.tokens;
						}
						if (table === schema.videos) return [{ name: "Launch demo" }];
						if (table === schema.users) return [{ name: "Alex" }];
						return [];
					},
				};
				return query;
			},
			insert: () => ({
				values: async ({ id }: { id: string }) => {
					mocks.claimAttempts.push(id);
				},
			}),
			delete: (table: unknown) => ({
				where: (condition: unknown) => {
					mocks.deleted.push({ table, condition });
					const done = Promise.resolve();
					return Object.assign(done, { limit: async () => {} });
				},
			}),
		}),
	};
});

import * as schemaRef from "@cap/database/schema";
import { deliverNotificationPush, deliverPushToUser } from "@/lib/mobile-push";

const apns = { keyId: "k", teamId: "t", privateKey: "p" };
const fcm = { projectId: "cap", clientEmail: "push@cap", privateKey: "p" };
const iphone: Row = {
	token: "aa11",
	provider: "apns",
	environment: "production",
};
const testIphone: Row = {
	token: "bb22",
	provider: "apns",
	environment: "sandbox",
};
const android: Row = {
	token: "cPhoneZk3_-Qx7AbCdEfGh",
	provider: "fcm",
	environment: null,
};
const otherAndroid: Row = {
	token: "dTabletk3_-Qx7AbCdEfGh",
	provider: "fcm",
	environment: null,
};

const comment = {
	type: "comment" as const,
	recipientId: "owner",
	videoId: "cap1",
	authorId: "author",
	content: "Love it",
};
const message = {
	title: "Launch demo",
	body: "Alex commented: Love it",
	capId: "cap1",
};

beforeEach(() => {
	mocks.apnsConfig = apns;
	mocks.fcmConfig = fcm;
	mocks.tokens = [iphone, android, testIphone, otherAndroid];
	mocks.tokenReads = 0;
	mocks.claimAttempts = [];
	mocks.apnsResults = new Map();
	mocks.fcmResults = new Map();
	mocks.apnsSent = [];
	mocks.fcmSent = [];
	mocks.deleted = [];
});

const deletedTokens = () =>
	mocks.deleted
		.filter((entry) => entry.table === schemaRef.mobilePushTokens)
		.map((entry) => new MySqlDialect().sqlToQuery(entry.condition as SQL));

describe("push delivery by provider", () => {
	it("sends each token through its own provider when both are configured", async () => {
		await deliverNotificationPush(comment);
		expect(mocks.apnsSent).toEqual([
			{
				config: apns,
				targets: [
					{ token: "aa11", environment: "production" },
					{ token: "bb22", environment: "sandbox" },
				],
				message,
			},
		]);
		expect(mocks.fcmSent).toEqual([
			{
				config: fcm,
				installationIds: ["cPhoneZk3_-Qx7AbCdEfGh", "dTabletk3_-Qx7AbCdEfGh"],
				message,
			},
		]);
		expect(mocks.tokenReads).toBe(1);
	});

	it("still delivers to Android when APNs isn't configured", async () => {
		mocks.apnsConfig = null;
		await deliverNotificationPush(comment);
		expect(mocks.apnsSent).toHaveLength(0);
		expect(mocks.fcmSent).toEqual([
			{
				config: fcm,
				installationIds: ["cPhoneZk3_-Qx7AbCdEfGh", "dTabletk3_-Qx7AbCdEfGh"],
				message,
			},
		]);
	});

	it("still delivers to iPhone when FCM isn't configured", async () => {
		mocks.fcmConfig = null;
		await deliverNotificationPush(comment);
		expect(mocks.fcmSent).toHaveLength(0);
		expect(mocks.apnsSent).toEqual([
			{
				config: apns,
				targets: [
					{ token: "aa11", environment: "production" },
					{ token: "bb22", environment: "sandbox" },
				],
				message,
			},
		]);
	});

	it("reads no tokens and sends nothing when neither is configured", async () => {
		mocks.apnsConfig = null;
		mocks.fcmConfig = null;
		await deliverNotificationPush({ ...comment, type: "view" });
		await deliverPushToUser("owner", message);
		expect(mocks.tokenReads).toBe(0);
		expect(mocks.claimAttempts).toHaveLength(0);
		expect(mocks.apnsSent).toHaveLength(0);
		expect(mocks.fcmSent).toHaveLength(0);
	});

	it("claims no view push when the only tokens belong to an unconfigured provider", async () => {
		const view = { ...comment, type: "view" as const, content: undefined };
		mocks.apnsConfig = null;
		mocks.tokens = [iphone, testIphone];
		await deliverNotificationPush(view);
		mocks.apnsConfig = apns;
		mocks.fcmConfig = null;
		mocks.tokens = [android];
		await deliverNotificationPush(view);
		expect(mocks.claimAttempts).toHaveLength(0);
		expect(mocks.apnsSent).toHaveLength(0);
		expect(mocks.fcmSent).toHaveLength(0);
	});

	it("claims the view window once for an Android-only recipient", async () => {
		mocks.apnsConfig = null;
		mocks.tokens = [android];
		await deliverNotificationPush({
			...comment,
			type: "view",
			content: undefined,
		});
		expect(mocks.claimAttempts).toHaveLength(1);
		expect(mocks.fcmSent).toEqual([
			{
				config: fcm,
				installationIds: ["cPhoneZk3_-Qx7AbCdEfGh"],
				message: { ...message, body: "Alex watched your Cap" },
			},
		]);
	});

	it("never sends a token without an environment to Apple", async () => {
		mocks.tokens = [{ token: "cc33", provider: "apns", environment: null }];
		await deliverNotificationPush(comment);
		expect(mocks.apnsSent).toHaveLength(0);
		expect(mocks.fcmSent).toHaveLength(0);
	});

	it("deletes the tokens either provider reports as dead and keeps the rest", async () => {
		mocks.apnsResults = new Map([
			["aa11", "invalid-token"],
			["bb22", "sent"],
		]);
		mocks.fcmResults = new Map([
			["cPhoneZk3_-Qx7AbCdEfGh", "failed"],
			["dTabletk3_-Qx7AbCdEfGh", "invalid-token"],
		]);
		await deliverNotificationPush(comment);
		const deleted = deletedTokens();
		expect(deleted).toHaveLength(1);
		expect(deleted[0]?.sql).toContain("`mobile_push_tokens`.`token` in (?, ?)");
		expect(deleted[0]?.params).toEqual(["aa11", "dTabletk3_-Qx7AbCdEfGh"]);
	});

	it("deletes dead Android registrations when only FCM is configured", async () => {
		mocks.apnsConfig = null;
		mocks.fcmResults = new Map([
			["cPhoneZk3_-Qx7AbCdEfGh", "invalid-token"],
			["dTabletk3_-Qx7AbCdEfGh", "sent"],
		]);
		await deliverNotificationPush(comment);
		const deleted = deletedTokens();
		expect(deleted).toHaveLength(1);
		expect(deleted[0]?.params).toEqual(["cPhoneZk3_-Qx7AbCdEfGh"]);
	});

	it("skips the delete when every token worked", async () => {
		mocks.apnsResults = new Map([
			["aa11", "sent"],
			["bb22", "sent"],
		]);
		mocks.fcmResults = new Map([
			["cPhoneZk3_-Qx7AbCdEfGh", "sent"],
			["dTabletk3_-Qx7AbCdEfGh", "failed"],
		]);
		await deliverNotificationPush(comment);
		expect(deletedTokens()).toHaveLength(0);
	});

	it("delivers a prepared message to both providers", async () => {
		mocks.fcmResults = new Map([["cPhoneZk3_-Qx7AbCdEfGh", "invalid-token"]]);
		await deliverPushToUser("owner", message);
		expect(mocks.apnsSent).toHaveLength(1);
		expect(mocks.apnsSent[0]?.message).toEqual(message);
		expect(mocks.fcmSent).toHaveLength(1);
		expect(mocks.fcmSent[0]?.message).toEqual(message);
		expect(deletedTokens()[0]?.params).toEqual(["cPhoneZk3_-Qx7AbCdEfGh"]);
	});
});
