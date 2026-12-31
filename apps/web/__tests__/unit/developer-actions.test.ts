import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/infra-access", () => ({
	canUseInfra: () => true,
}));

const firstMonth = vi.hoisted(() => ({
	atDelete: vi.fn(),
	forDeletedApp: vi.fn(),
}));

vi.mock("@/lib/infra-storage-minimum", () => ({
	settleFirstMonthAtDelete: firstMonth.atDelete,
	settleFirstMonthsForDeletedApp: firstMonth.forDeletedApp,
}));

vi.mock("@cap/database", () => {
	const mockDb = {
		select: vi.fn(() => mockDb),
		insert: vi.fn(() => mockDb),
		update: vi.fn(() => mockDb),
		delete: vi.fn(() => mockDb),
		from: vi.fn(() => mockDb),
		set: vi.fn(() => mockDb),
		where: vi.fn(() => mockDb),
		limit: vi.fn(() => Promise.resolve([])),
		values: vi.fn(() => Promise.resolve()),
		transaction: vi.fn((fn) => fn(mockDb)),
		leftJoin: vi.fn(() => mockDb),
		innerJoin: vi.fn(() => mockDb),
		orderBy: vi.fn(() => mockDb),
		offset: vi.fn(() => mockDb),
	};
	return {
		db: () => mockDb,
		__mockDb: mockDb,
	};
});

vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: vi.fn(),
}));

vi.mock("@cap/database/helpers", () => ({
	nanoId: vi.fn(() => "test-nano-id"),
	nanoIdLong: vi.fn(() => "test-nano-id-long-value"),
}));

vi.mock("@cap/database/crypto", () => ({
	encrypt: vi.fn(async (value: string) => `encrypted:${value}`),
}));

vi.mock("@/lib/infra-balance", async (original) => ({
	...(await original<typeof import("@/lib/infra-balance")>()),
	heldTranscriptMicroCredits: async () => 0,
}));

vi.mock("@cap/database/schema", () => ({
	developerApps: {
		id: "id",
		ownerId: "ownerId",
		deletedAt: "deletedAt",
	},
	developerApiKeys: {
		id: "id",
		appId: "appId",
		keyType: "keyType",
		keyPrefix: "keyPrefix",
		keyHash: "keyHash",
		encryptedKey: "encryptedKey",
		revokedAt: "revokedAt",
	},
	developerAppDomains: {
		id: "id",
		appId: "appId",
		domain: "domain",
	},
	developerVideos: {
		id: "id",
		appId: "appId",
		name: "name",
		deletedAt: "deletedAt",
		updatedAt: "updatedAt",
	},
	developerCreditAccounts: {
		id: "id",
		appId: "appId",
		balanceMicroCredits: "balanceMicroCredits",
		autoTopUpEnabled: "autoTopUpEnabled",
		autoTopUpThresholdMicroCredits: "autoTopUpThresholdMicroCredits",
		autoTopUpAmountCents: "autoTopUpAmountCents",
	},
	developerCreditTransactions: {},
}));

vi.mock("@/lib/developer-app-limits", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/lib/developer-app-limits")>()),
	developerAppCreationLimited: async () => false,
	developerKeyRotationLimited: async () => false,
	reserveDeveloperAppSlot: async () => true,
}));

vi.mock("@/lib/developer-key-hash", () => ({
	hashKey: vi.fn(() => Promise.resolve("mocked-hash-value")),
	keyHashCandidates: vi.fn(() => Promise.resolve(["mocked-hash-value"])),
}));

vi.mock("next/cache", () => ({
	revalidatePath: vi.fn(),
}));

const purge = vi.hoisted(() => vi.fn(async () => undefined));
vi.mock("@vercel/functions", () => ({
	dangerouslyDeleteByTag: purge,
}));

vi.mock("@/lib/developer-video-cancel", () => ({
	cancelDeveloperVideoEncodes: vi.fn(async () => undefined),
}));

vi.mock("drizzle-orm", () => ({
	and: vi.fn((...args: unknown[]) => args),
	eq: vi.fn((field: unknown, value: unknown) => ({ field, value })),
	isNull: vi.fn((field: unknown) => ({ isNull: field })),
	sql: vi.fn(),
}));

import * as capDatabase from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { cancelDeveloperVideoEncodes } from "@/lib/developer-video-cancel";

const mockCancelEncodes = cancelDeveloperVideoEncodes as ReturnType<
	typeof vi.fn
>;
const mockGetCurrentUser = getCurrentUser as ReturnType<typeof vi.fn>;

type MockFn = ReturnType<typeof vi.fn>;
interface MockDb {
	select: MockFn;
	insert: MockFn;
	update: MockFn;
	delete: MockFn;
	from: MockFn;
	set: MockFn;
	where: MockFn;
	limit: MockFn;
	values: MockFn;
	transaction: MockFn;
	leftJoin: MockFn;
	innerJoin: MockFn;
	orderBy: MockFn;
	offset: MockFn;
	[key: string]: MockFn | undefined;
}

const mockDb = (capDatabase as unknown as { __mockDb: MockDb }).__mockDb;

const mockUser = { id: "user-123", email: "test@example.com" };
const mockApp = {
	id: "app-456",
	ownerId: "user-123",
	name: "Test App",
	environment: "development",
	deletedAt: null,
};

function resetMockDb() {
	for (const key of Object.keys(mockDb)) {
		const fn = mockDb[key];
		if (fn && typeof fn.mockClear === "function") {
			fn.mockClear();
		}
	}
	mockDb.select.mockReturnValue(mockDb);
	mockDb.insert.mockReturnValue(mockDb);
	mockDb.update.mockReturnValue(mockDb);
	mockDb.delete.mockReturnValue(mockDb);
	mockDb.from.mockReturnValue(mockDb);
	mockDb.set.mockReturnValue(mockDb);
	mockDb.where.mockReturnValue(mockDb);
	mockDb.limit.mockReturnValue(Promise.resolve([]));
	mockDb.values.mockReturnValue(Promise.resolve());
	mockDb.leftJoin.mockReturnValue(mockDb);
	mockDb.innerJoin.mockReturnValue(mockDb);
	mockDb.orderBy.mockReturnValue(mockDb);
	mockDb.offset.mockReturnValue(mockDb);
	mockDb.transaction.mockImplementation((fn) => fn(mockDb));
}

describe("createDeveloperApp", () => {
	let createDeveloperApp: typeof import("@/actions/developers/create-app").createDeveloperApp;

	beforeEach(async () => {
		vi.clearAllMocks();
		resetMockDb();
		const mod = await import("@/actions/developers/create-app");
		createDeveloperApp = mod.createDeveloperApp;
	});

	const create = async (name: string) => {
		const result = await createDeveloperApp({
			name,
			environment: "development",
		});
		if ("success" in result) throw new Error(result.message);
		return result;
	};

	it("throws Unauthorized when no user", async () => {
		mockGetCurrentUser.mockResolvedValue(null);
		await expect(
			createDeveloperApp({ name: "Test", environment: "development" }),
		).rejects.toThrow("Unauthorized");
	});

	it("returns a message instead of throwing for an empty name", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		await expect(
			createDeveloperApp({ name: "", environment: "development" }),
		).resolves.toEqual({ success: false, message: "Give the app a name." });
		await expect(
			createDeveloperApp({ name: "   ", environment: "development" }),
		).resolves.toEqual({ success: false, message: "Give the app a name." });
		expect(mockDb.insert).not.toHaveBeenCalled();
	});

	it("creates app with trimmed name", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		await createDeveloperApp({
			name: "  My App  ",
			environment: "production",
		});

		expect(mockDb.insert).toHaveBeenCalled();
		const firstValuesCall = mockDb.values.mock.calls[0]?.[0];
		expect(firstValuesCall).toMatchObject({
			name: "My App",
			environment: "production",
			ownerId: "user-123",
		});
	});

	it("creates public key with cpk_ prefix", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		const result = await create("Test");
		expect(result.publicKey).toMatch(/^cpk_/);
	});

	it("creates secret key with csk_ prefix", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		const result = await create("Test");
		expect(result.secretKey).toMatch(/^csk_/);
	});

	it("creates credit account alongside app", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		await createDeveloperApp({
			name: "Test",
			environment: "development",
		});

		expect(mockDb.insert).toHaveBeenCalledTimes(3);
	});

	it("returns appId, publicKey, secretKey", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		const result = await create("Test");

		expect(result).toHaveProperty("appId");
		expect(result).toHaveProperty("publicKey");
		expect(result).toHaveProperty("secretKey");
		expect(result.appId).toBe("test-nano-id");
	});

	it("public key prefix is first 12 chars", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		const result = await create("Test");

		const expectedPrefix = result.publicKey.slice(0, 12);
		const keysValuesCall = mockDb.values.mock.calls[1]?.[0];
		const publicKeyEntry = keysValuesCall.find(
			(entry: Record<string, unknown>) => entry.keyType === "public",
		);
		expect(publicKeyEntry.keyPrefix).toBe(expectedPrefix);
	});
});

describe("deleteDeveloperApp", () => {
	let deleteDeveloperApp: typeof import("@/actions/developers/delete-app").deleteDeveloperApp;

	beforeEach(async () => {
		vi.clearAllMocks();
		resetMockDb();
		const mod = await import("@/actions/developers/delete-app");
		deleteDeveloperApp = mod.deleteDeveloperApp;
	});

	it("throws Unauthorized when no user", async () => {
		mockGetCurrentUser.mockResolvedValue(null);
		await expect(deleteDeveloperApp("app-456")).rejects.toThrow("Unauthorized");
	});

	it("throws App not found when app does not exist", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValue([]);
		await expect(deleteDeveloperApp("app-456")).rejects.toThrow(
			"App not found",
		);
	});

	it("soft deletes by setting deletedAt", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		await deleteDeveloperApp("app-456");

		expect(mockDb.update).toHaveBeenCalled();
		expect(mockDb.set).toHaveBeenCalledWith(
			expect.objectContaining({ deletedAt: expect.any(Date) }),
		);
	});

	it("returns success true", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		const result = await deleteDeveloperApp("app-456");
		expect(result).toEqual({ success: true });
	});

	it("settles the first month of the videos this delete stamped, after the delete", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		await deleteDeveloperApp("app-456");
		const stamps = mockDb.set.mock.calls
			.map(([values]) => (values as { deletedAt?: Date }).deletedAt)
			.filter(Boolean);
		expect(stamps).toHaveLength(2);
		expect(stamps[0]?.getMilliseconds()).toBe(0);
		expect(firstMonth.forDeletedApp).toHaveBeenCalledWith("app-456", stamps[0]);
		expect(stamps[1]).toBe(stamps[0]);
	});

	it("cancels the app's encode jobs once the delete has committed", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		let committed = false;
		mockDb.transaction.mockImplementationOnce(async (fn) => {
			await fn(mockDb);
			committed = true;
		});
		mockCancelEncodes.mockImplementationOnce(async () => {
			expect(committed).toBe(true);
		});

		await deleteDeveloperApp("app-456");

		const stamps = mockDb.set.mock.calls.map(
			([values]) => values.deletedAt ?? values.revokedAt,
		);
		const deletedAt = stamps[0];
		expect(deletedAt).toBeInstanceOf(Date);
		expect(deletedAt.getTime() % 1000).toBe(0);
		expect(stamps).toEqual([deletedAt, deletedAt, deletedAt]);
		expect(mockCancelEncodes).toHaveBeenCalledExactlyOnceWith({
			appId: "app-456",
			deletedAt,
		});
	});

	it("cancels nothing for an app it could not find", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValue([]);
		await expect(deleteDeveloperApp("app-456")).rejects.toThrow();
		expect(mockCancelEncodes).not.toHaveBeenCalled();
		expect(purge).not.toHaveBeenCalled();
	});

	it("drops the cached playback of every video in the app once the delete has committed", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		let committed = false;
		mockDb.transaction.mockImplementationOnce(async (fn) => {
			await fn(mockDb);
			committed = true;
		});
		purge.mockImplementationOnce(async () => {
			expect(committed).toBe(true);
		});

		await deleteDeveloperApp("app-456");

		expect(purge.mock.calls).toEqual([["infra-app-app-456"]]);
	});
});

describe("updateDeveloperApp", () => {
	let updateDeveloperApp: typeof import("@/actions/developers/update-app").updateDeveloperApp;

	beforeEach(async () => {
		vi.clearAllMocks();
		resetMockDb();
		const mod = await import("@/actions/developers/update-app");
		updateDeveloperApp = mod.updateDeveloperApp;
	});

	it("throws Unauthorized when no user", async () => {
		mockGetCurrentUser.mockResolvedValue(null);
		await expect(
			updateDeveloperApp({ appId: "app-456", name: "New" }),
		).rejects.toThrow("Unauthorized");
	});

	it("throws App not found when app does not exist", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValue([]);
		await expect(
			updateDeveloperApp({ appId: "app-456", name: "New" }),
		).rejects.toThrow("App not found");
	});

	it("updates name when provided", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		await updateDeveloperApp({ appId: "app-456", name: "Updated Name" });

		expect(mockDb.set).toHaveBeenCalledWith(
			expect.objectContaining({ name: "Updated Name" }),
		);
	});

	it("updates environment when provided", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		await updateDeveloperApp({
			appId: "app-456",
			environment: "production",
		});

		expect(mockDb.set).toHaveBeenCalledWith(
			expect.objectContaining({ environment: "production" }),
		);
	});

	it("trims name before saving", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		await updateDeveloperApp({ appId: "app-456", name: "  Trimmed  " });

		expect(mockDb.set).toHaveBeenCalledWith(
			expect.objectContaining({ name: "Trimmed" }),
		);
	});

	it("skips update when no fields provided", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		await updateDeveloperApp({ appId: "app-456" });

		expect(mockDb.update).not.toHaveBeenCalled();
	});

	it("returns success true", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		const result = await updateDeveloperApp({
			appId: "app-456",
			name: "New",
		});
		expect(result).toEqual({ success: true });
	});

	it("returns a message instead of throwing for an empty name", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		await expect(
			updateDeveloperApp({ appId: "app-456", name: "   " }),
		).resolves.toEqual({ success: false, message: "Give the app a name." });
		expect(mockDb.update).not.toHaveBeenCalled();
	});
});

describe("addDeveloperDomain", () => {
	let addDeveloperDomain: typeof import("@/actions/developers/add-domain").addDeveloperDomain;

	beforeEach(async () => {
		vi.clearAllMocks();
		resetMockDb();
		const mod = await import("@/actions/developers/add-domain");
		addDeveloperDomain = mod.addDeveloperDomain;
	});

	it("throws Unauthorized when no user", async () => {
		mockGetCurrentUser.mockResolvedValue(null);
		await expect(
			addDeveloperDomain("app-456", "https://example.com"),
		).rejects.toThrow("Unauthorized");
	});

	it("returns a plain message instead of throwing for an empty domain", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		for (const empty of ["", "   "]) {
			await expect(addDeveloperDomain("app-456", empty)).resolves.toEqual({
				success: false,
				message: "Enter a domain, for example myshop.com.",
			});
		}
		expect(mockDb.insert).not.toHaveBeenCalled();
	});

	it("returns a plain message instead of throwing for an invalid domain", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		for (const invalid of [
			"not a domain",
			"just-hostname",
			"ftp://example.com",
			"javascript:alert(1)",
		]) {
			const result = await addDeveloperDomain("app-456", invalid);
			expect(result).toMatchObject({ success: false });
			expect(result).toHaveProperty("message", expect.any(String));
		}
		expect(mockDb.insert).not.toHaveBeenCalled();
	});

	it("accepts a bare domain as an https origin", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		const result = await addDeveloperDomain("app-456", "myshop.com");

		expect(result).toEqual({ success: true, domain: "https://myshop.com" });
		expect(mockDb.values).toHaveBeenCalledWith(
			expect.objectContaining({ domain: "https://myshop.com" }),
		);
	});

	it("stores the origin and drops a path and query", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		const result = await addDeveloperDomain(
			"app-456",
			"https://example.com/some/path?x=1",
		);

		expect(result).toEqual({ success: true, domain: "https://example.com" });
	});

	it("accepts http://localhost:3000", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		const result = await addDeveloperDomain("app-456", "http://localhost:3000");
		expect(result).toEqual({ success: true, domain: "http://localhost:3000" });
	});

	it("refuses a plain http site, which cannot embed the player", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		const result = await addDeveloperDomain("app-456", "http://myshop.com");
		expect(result).toEqual({
			success: false,
			message:
				"Only https sites can embed your player. Enter one like https://myshop.com.",
		});
		expect(mockDb.insert).not.toHaveBeenCalled();
	});

	it("normalizes to lowercase", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		await addDeveloperDomain("app-456", "HTTPS://EXAMPLE.COM");

		expect(mockDb.values).toHaveBeenCalledWith(
			expect.objectContaining({ domain: "https://example.com" }),
		);
	});

	it("says so when the domain is already allowed", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit
			.mockResolvedValueOnce([mockApp])
			.mockResolvedValueOnce([{ id: "domain-1" }]);

		await expect(addDeveloperDomain("app-456", "example.com")).resolves.toEqual(
			{
				success: false,
				message: "https://example.com is already allowed.",
			},
		);
		expect(mockDb.insert).not.toHaveBeenCalled();
	});

	it("throws App not found for an app the user does not own", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		await expect(
			addDeveloperDomain("app-456", "https://example.com"),
		).rejects.toThrow("App not found");
	});
});

describe("renameDeveloperVideo", () => {
	let renameDeveloperVideo: typeof import("@/actions/developers/rename-video").renameDeveloperVideo;

	beforeEach(async () => {
		vi.clearAllMocks();
		resetMockDb();
		const mod = await import("@/actions/developers/rename-video");
		renameDeveloperVideo = mod.renameDeveloperVideo;
	});

	it("throws Unauthorized when no user", async () => {
		mockGetCurrentUser.mockResolvedValue(null);
		await expect(
			renameDeveloperVideo("app-456", "video-1", "New name"),
		).rejects.toThrow("Unauthorized");
	});

	it("returns a message instead of throwing for an empty or overlong name", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		await expect(
			renameDeveloperVideo("app-456", "video-1", "   "),
		).resolves.toEqual({ success: false, message: "Give the video a name." });
		await expect(
			renameDeveloperVideo("app-456", "video-1", "a".repeat(256)),
		).resolves.toMatchObject({ success: false });
		expect(mockDb.update).not.toHaveBeenCalled();
	});

	it("throws Video not found for a video outside the user's apps", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		await expect(
			renameDeveloperVideo("app-456", "video-1", "New name"),
		).rejects.toThrow("Video not found");
		expect(mockDb.update).not.toHaveBeenCalled();
	});

	it("saves the trimmed name", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([{ id: "video-1" }]);

		await expect(
			renameDeveloperVideo("app-456", "video-1", "  Launch film  "),
		).resolves.toEqual({ success: true, name: "Launch film" });
		expect(mockDb.set).toHaveBeenCalledWith(
			expect.objectContaining({ name: "Launch film" }),
		);
	});
});

describe("removeDeveloperDomain", () => {
	let removeDeveloperDomain: typeof import("@/actions/developers/remove-domain").removeDeveloperDomain;

	beforeEach(async () => {
		vi.clearAllMocks();
		resetMockDb();
		const mod = await import("@/actions/developers/remove-domain");
		removeDeveloperDomain = mod.removeDeveloperDomain;
	});

	it("throws Unauthorized when no user", async () => {
		mockGetCurrentUser.mockResolvedValue(null);
		await expect(
			removeDeveloperDomain("app-456", "domain-789"),
		).rejects.toThrow("Unauthorized");
	});

	it("throws App not found when app does not exist", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValue([]);
		await expect(
			removeDeveloperDomain("app-456", "domain-789"),
		).rejects.toThrow("App not found");
	});

	it("deletes domain record", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		await removeDeveloperDomain("app-456", "domain-789");

		expect(mockDb.delete).toHaveBeenCalled();
	});

	it("returns success true", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		const result = await removeDeveloperDomain("app-456", "domain-789");
		expect(result).toEqual({ success: true });
	});
});

describe("regenerateDeveloperKeys", () => {
	let regenerateDeveloperKeys: typeof import("@/actions/developers/regenerate-keys").regenerateDeveloperKeys;

	beforeEach(async () => {
		vi.clearAllMocks();
		resetMockDb();
		const mod = await import("@/actions/developers/regenerate-keys");
		regenerateDeveloperKeys = mod.regenerateDeveloperKeys;
	});

	it("throws Unauthorized when no user", async () => {
		mockGetCurrentUser.mockResolvedValue(null);
		await expect(regenerateDeveloperKeys("app-456")).rejects.toThrow(
			"Unauthorized",
		);
	});

	it("throws App not found when app does not exist", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValue([]);
		await expect(regenerateDeveloperKeys("app-456")).rejects.toThrow(
			"App not found",
		);
	});

	it("revokes all existing active keys", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		await regenerateDeveloperKeys("app-456");

		expect(mockDb.update).toHaveBeenCalled();
		expect(mockDb.set).toHaveBeenCalledWith(
			expect.objectContaining({ revokedAt: expect.any(Date) }),
		);
	});

	const rotate = async () => {
		const result = await regenerateDeveloperKeys("app-456");
		if ("success" in result) throw new Error(result.message);
		return result;
	};

	it("creates new public and secret keys", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		const result = await rotate();

		expect(result.publicKey).toMatch(/^cpk_/);
		expect(result.secretKey).toMatch(/^csk_/);
	});

	it("returns new publicKey and secretKey", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		const result = await rotate();

		expect(result).toHaveProperty("publicKey");
		expect(result).toHaveProperty("secretKey");
		expect(typeof result.publicKey).toBe("string");
		expect(typeof result.secretKey).toBe("string");
	});
});

describe("addCreditsToAccount", () => {
	let addCreditsToAccount: typeof import("@/lib/developer-credits").addCreditsToAccount;

	beforeEach(async () => {
		vi.clearAllMocks();
		resetMockDb();
		const mod = await import("@/lib/developer-credits");
		addCreditsToAccount = mod.addCreditsToAccount;
	});

	it("correctly calculates micro-credits from cents", async () => {
		mockDb.transaction.mockImplementation(async (fn) => {
			const txDb = { ...mockDb };
			txDb.select = vi.fn(() => txDb) as unknown as ReturnType<typeof vi.fn>;
			txDb.from = vi.fn(() => txDb) as unknown as ReturnType<typeof vi.fn>;
			txDb.where = vi.fn(() => txDb) as unknown as ReturnType<typeof vi.fn>;
			txDb.update = vi.fn(() => txDb) as unknown as ReturnType<typeof vi.fn>;
			txDb.set = vi.fn(() => txDb) as unknown as ReturnType<typeof vi.fn>;
			txDb.insert = vi.fn(() => txDb) as unknown as ReturnType<typeof vi.fn>;
			txDb.values = vi.fn(() => Promise.resolve()) as unknown as ReturnType<
				typeof vi.fn
			>;
			txDb.limit = vi.fn(() =>
				Promise.resolve([{ balanceMicroCredits: 1000000 }]),
			) as unknown as ReturnType<typeof vi.fn>;
			return fn(txDb);
		});

		const result = await addCreditsToAccount({
			accountId: "account-001",
			amountCents: 1000,
		});
		expect(result).toBe(1000000);
	});

	it("creates topup transaction record with referenceType", async () => {
		let capturedValues: Record<string, unknown> | null = null;
		mockDb.transaction.mockImplementation(async (fn) => {
			const txDb = { ...mockDb };
			txDb.select = vi.fn(() => txDb) as unknown as ReturnType<typeof vi.fn>;
			txDb.from = vi.fn(() => txDb) as unknown as ReturnType<typeof vi.fn>;
			txDb.where = vi.fn(() => txDb) as unknown as ReturnType<typeof vi.fn>;
			txDb.update = vi.fn(() => txDb) as unknown as ReturnType<typeof vi.fn>;
			txDb.set = vi.fn(() => txDb) as unknown as ReturnType<typeof vi.fn>;
			txDb.insert = vi.fn(() => txDb) as unknown as ReturnType<typeof vi.fn>;
			txDb.values = vi.fn((vals: Record<string, unknown>) => {
				capturedValues = vals;
				return Promise.resolve();
			}) as unknown as ReturnType<typeof vi.fn>;
			txDb.limit = vi.fn(() =>
				Promise.resolve([{ balanceMicroCredits: 500000 }]),
			) as unknown as ReturnType<typeof vi.fn>;
			txDb.limit.mockReturnValueOnce({
				for: vi.fn().mockResolvedValue([{ balanceMicroCredits: 0 }]),
			});
			txDb.limit.mockResolvedValueOnce([]);
			return fn(txDb);
		});

		await addCreditsToAccount({
			accountId: "account-001",
			amountCents: 500,
			referenceId: "pi_test123",
			referenceType: "stripe_payment_intent",
		});
		expect(capturedValues).toMatchObject({
			type: "topup",
			referenceId: "pi_test123",
			referenceType: "stripe_payment_intent",
		});
	});

	it("returns the new balance", async () => {
		mockDb.transaction.mockImplementation(async (fn) => {
			const txDb = { ...mockDb };
			txDb.select = vi.fn(() => txDb) as unknown as ReturnType<typeof vi.fn>;
			txDb.from = vi.fn(() => txDb) as unknown as ReturnType<typeof vi.fn>;
			txDb.where = vi.fn(() => txDb) as unknown as ReturnType<typeof vi.fn>;
			txDb.update = vi.fn(() => txDb) as unknown as ReturnType<typeof vi.fn>;
			txDb.set = vi.fn(() => txDb) as unknown as ReturnType<typeof vi.fn>;
			txDb.insert = vi.fn(() => txDb) as unknown as ReturnType<typeof vi.fn>;
			txDb.values = vi.fn(() => Promise.resolve()) as unknown as ReturnType<
				typeof vi.fn
			>;
			txDb.limit = vi.fn(() =>
				Promise.resolve([{ balanceMicroCredits: 750000 }]),
			) as unknown as ReturnType<typeof vi.fn>;
			return fn(txDb);
		});

		const result = await addCreditsToAccount({
			accountId: "account-001",
			amountCents: 750,
		});
		expect(result).toBe(750000);
	});
});

describe("deleteDeveloperVideo", () => {
	let deleteDeveloperVideo: typeof import("@/actions/developers/delete-video").deleteDeveloperVideo;

	beforeEach(async () => {
		vi.clearAllMocks();
		resetMockDb();
		const mod = await import("@/actions/developers/delete-video");
		deleteDeveloperVideo = mod.deleteDeveloperVideo;
	});

	it("throws Unauthorized when no user", async () => {
		mockGetCurrentUser.mockResolvedValue(null);
		await expect(deleteDeveloperVideo("app-456", "video-001")).rejects.toThrow(
			"Unauthorized",
		);
	});

	it("throws App not found when app does not exist", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValue([]);
		await expect(deleteDeveloperVideo("app-456", "video-001")).rejects.toThrow(
			"App not found",
		);
	});

	it("soft deletes video and settles its first month after the delete", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		mockDb.where
			.mockReturnValueOnce(mockDb)
			.mockResolvedValueOnce([{ affectedRows: 1 }] as never);
		await deleteDeveloperVideo("app-456", "video-001");

		expect(mockDb.update).toHaveBeenCalled();
		expect(mockDb.set).toHaveBeenCalledWith(
			expect.objectContaining({ deletedAt: expect.any(Date) }),
		);
		expect(firstMonth.atDelete).toHaveBeenCalledWith("video-001");
	});

	it("does not settle anything when the video was already deleted or is another app's", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		mockDb.where
			.mockReturnValueOnce(mockDb)
			.mockResolvedValueOnce([{ affectedRows: 0 }] as never);
		await deleteDeveloperVideo("app-456", "video-001");

		expect(firstMonth.atDelete).not.toHaveBeenCalled();
		expect(purge).not.toHaveBeenCalled();
	});

	it("drops the video's cached playback after the delete is written", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		mockDb.where
			.mockReturnValueOnce(mockDb)
			.mockResolvedValueOnce([{ affectedRows: 1 }] as never);

		await deleteDeveloperVideo("app-456", "video-001");

		expect(purge.mock.calls).toEqual([["infra-video-video-001"]]);
		const [deleteWrite] = mockDb.set.mock.invocationCallOrder;
		const [purged] = purge.mock.invocationCallOrder;
		expect(purged).toBeGreaterThan(deleteWrite ?? Infinity);
	});

	it("returns success true", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		mockDb.where
			.mockReturnValueOnce(mockDb)
			.mockResolvedValueOnce([{ affectedRows: 1 }] as never);
		const result = await deleteDeveloperVideo("app-456", "video-001");
		expect(result).toEqual({ success: true });
	});

	it("cancels the video's encode jobs after the delete is written", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValueOnce([mockApp]);
		mockDb.where
			.mockReturnValueOnce(mockDb)
			.mockResolvedValueOnce([{ affectedRows: 1 }] as never);

		await deleteDeveloperVideo("app-456", "video-001");

		expect(mockCancelEncodes).toHaveBeenCalledExactlyOnceWith({
			appId: "app-456",
			videoId: "video-001",
		});
		const [deleteWrite] = mockDb.set.mock.invocationCallOrder;
		const [cancel] = mockCancelEncodes.mock.invocationCallOrder;
		expect(cancel).toBeGreaterThan(deleteWrite ?? Infinity);
	});

	it("cancels nothing when the caller does not own the app", async () => {
		mockGetCurrentUser.mockResolvedValue(mockUser);
		mockDb.limit.mockResolvedValue([]);
		await expect(deleteDeveloperVideo("app-456", "video-001")).rejects.toThrow(
			"App not found",
		);
		expect(mockCancelEncodes).not.toHaveBeenCalled();
	});
});
