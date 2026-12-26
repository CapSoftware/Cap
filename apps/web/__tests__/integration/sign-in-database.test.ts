import { createHash, randomBytes } from "node:crypto";
import { nanoId, nanoIdLong } from "@cap/database/helpers";
import * as Db from "@cap/database/schema";
import { Database } from "@cap/web-backend/src/Database";
import { Organisation, User } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import type { MySql2Database } from "drizzle-orm/mysql2";
import { Effect } from "effect";
import { Hono } from "hono";
import { describe, expect, it, vi } from "vitest";
import { withDeveloperSecretAuth } from "@/app/api/utils";
import {
	createAgentAuthorizationCode,
	hashAgentSecret,
} from "@/lib/agent-auth";
import { exchangeAgentAuthorizationCode } from "@/lib/agent-token";
import { hashKey } from "@/lib/developer-key-hash";
import { exchangeMcpCode, mcpResource } from "@/lib/mcp-auth";
import { hasTestDatabase, withTestDatabase } from "./test-database";

let database: MySql2Database;
vi.mock("server-only", () => ({}));
vi.mock("@cap/database", () => ({ db: () => database }));
vi.mock("@cap/web-backend", () => import("@cap/web-backend/src/Database"));
vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_WEB_URL: "https://example.com" },
	serverEnv: () => ({ WEB_URL: "https://example.com" }),
}));
vi.mock("@cap/database/server-secrets", () => ({
	serverSecrets: () => ({ sign: "test-only", verify: ["test-only"] }),
}));

const redirectUri = "http://127.0.0.1:4567/callback";
const verifier = () => randomBytes(32).toString("base64url");
const challenge = (value: string) =>
	createHash("sha256").update(value).digest("base64url");
const withAccount = (
	run: (db: MySql2Database, userId: User.UserId) => Promise<void>,
) =>
	withTestDatabase(async (db) => {
		database = db;
		const userId = User.UserId.make(nanoId());
		await db.insert(Db.users).values({
			id: userId,
			email: `${userId}@example.com`,
			activeOrganizationId: Organisation.OrganisationId.make(nanoId()),
		});
		await run(db, userId);
	});

describe.runIf(hasTestDatabase)("Sign-in", () => {
	it("exchanges an MCP code only with its matching verifier", () =>
		withAccount(async (db, userId) => {
			const code = `cap_mcp_code_${verifier()}`;
			const clientId = nanoId();
			const resource = mcpResource();
			const correct = verifier();
			await db.insert(Db.mcpOAuthCodes).values({
				id: nanoId(),
				userId,
				clientId,
				resource,
				redirectUri,
				scope: "caps:read",
				codeHash: hashAgentSecret(code),
				codeChallenge: challenge(correct),
				expiresAt: new Date(Date.now() + 60_000),
			});
			const exchange = (value: string) =>
				exchangeMcpCode(
					new URLSearchParams({
						code,
						client_id: clientId,
						redirect_uri: redirectUri,
						resource,
						code_verifier: value,
					}),
				);
			const grants = () =>
				db
					.select()
					.from(Db.mcpOAuthCodes)
					.where(eq(Db.mcpOAuthCodes.userId, userId));
			const tokens = () =>
				db
					.select()
					.from(Db.mcpOAuthTokens)
					.where(eq(Db.mcpOAuthTokens.userId, userId));
			const before = await grants();
			expect(await exchange(verifier())).toBeNull();
			expect(await grants()).toEqual(before);
			expect(await tokens()).toEqual([]);
			const result = await exchange(correct);
			if (!result) throw new Error("Expected an MCP token");
			expect(await grants()).toMatchObject([{ consumedAt: expect.any(Date) }]);
			expect(await tokens()).toMatchObject([
				{
					clientId,
					resource,
					accessHash: hashAgentSecret(result.access_token),
				},
			]);
		}));

	it.each(["verifier", "redirect"] as const)(
		"preserves a CLI code after a different %s",
		(field) =>
			withAccount(async (db, userId) => {
				const code = createAgentAuthorizationCode();
				const codeVerifier = verifier();
				await db.insert(Db.agentApiAuthorizationCodes).values({
					id: nanoId(),
					userId,
					redirectUri,
					scopes: ["caps:read"],
					codeHash: hashAgentSecret(code),
					codeChallenge: challenge(codeVerifier),
					expiresAt: new Date(Date.now() + 60_000),
				});
				const payload = { code, codeVerifier, redirectUri };
				const exchange = (request: typeof payload) =>
					exchangeAgentAuthorizationCode(request, nanoId()).pipe(
						Effect.provide(Database.Default),
						Effect.either,
						Effect.runPromise,
					);
				const grants = () =>
					db
						.select()
						.from(Db.agentApiAuthorizationCodes)
						.where(eq(Db.agentApiAuthorizationCodes.userId, userId));
				const keys = () =>
					db
						.select()
						.from(Db.agentApiKeys)
						.where(eq(Db.agentApiKeys.userId, userId));
				const before = await grants();
				const different =
					field === "verifier"
						? { codeVerifier: verifier() }
						: { redirectUri: "http://127.0.0.1:4568/callback" };
				expect(await exchange({ ...payload, ...different })).toMatchObject({
					_tag: "Left",
					left: { code: "INVALID_REQUEST" },
				});
				expect(await grants()).toEqual(before);
				expect(await keys()).toEqual([]);
				const result = await exchange(payload);
				if (result._tag === "Left") throw result.left;
				expect(await grants()).toMatchObject([
					{ consumedAt: expect.any(Date) },
				]);
				expect(await keys()).toMatchObject([
					{
						tokenHash: hashAgentSecret(result.right.accessToken),
						scopes: ["caps:read"],
					},
				]);
			}),
	);

	it("accepts an active developer key and refuses a revoked one", () =>
		withAccount(async (db, ownerId) => {
			const appId = nanoId();
			await db.insert(Db.developerApps).values({
				id: appId,
				ownerId,
				name: "Test",
				environment: "development",
			});
			const seedKey = async (revokedAt: Date | null) => {
				const key = `csk_test_${nanoIdLong()}`;
				const id = nanoId();
				await db.insert(Db.developerApiKeys).values({
					id,
					appId,
					keyType: "secret",
					mode: "test",
					keyHash: await hashKey(key),
					keyPrefix: key.slice(0, 12),
					encryptedKey: "unused",
					revokedAt,
				});
				return { id, key };
			};
			const active = await seedKey(null);
			const revoked = await seedKey(new Date());
			const api = new Hono().get("/", withDeveloperSecretAuth, (c) =>
				c.json({
					appId: c.get("developerAppId"),
					ownerId: c.get("developerOwnerId"),
					keyId: c.get("developerKeyId"),
				}),
			);
			const send = (key: string) =>
				api.request("/", { headers: { authorization: `Bearer ${key}` } });
			const read = (id: string) =>
				db
					.select()
					.from(Db.developerApiKeys)
					.where(eq(Db.developerApiKeys.id, id));
			const before = await read(revoked.id);
			expect((await send(revoked.key)).status).toBe(401);
			expect(await read(revoked.id)).toEqual(before);
			const response = await send(active.key);
			expect(response.status).toBe(200);
			// The transaction uses one MySQL connection, so this read follows the queued last-used update.
			expect(await read(active.id)).toMatchObject([
				{ lastUsedAt: expect.any(Date) },
			]);
			expect(await response.json()).toEqual({
				appId,
				ownerId,
				keyId: active.id,
			});
			expect(await read(revoked.id)).toEqual(before);
		}));
});
