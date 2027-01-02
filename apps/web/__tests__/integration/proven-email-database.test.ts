import { randomUUID } from "node:crypto";
import * as Db from "@cap/database/schema";
import { Organisation, User } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { drizzle, type MySql2Database } from "drizzle-orm/mysql2";
import { createPool, type Pool } from "mysql2/promise";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";

const fixture = vi.hoisted(() => ({ database: undefined as unknown }));

vi.mock("@cap/database", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/database")>()),
	db: () => {
		if (!fixture.database) throw new Error("Test database is not connected.");
		return fixture.database;
	},
}));

const { recordProvenEmail } = await import("@cap/database/auth/proven-email");

const databaseUrl = process.env.CAP_INFRA_TEST_DATABASE_URL;
const id = () => randomUUID().replaceAll("-", "").slice(0, 15);
const database = () => fixture.database as MySql2Database;

const createUser = async (verified = false) => {
	const userId = User.UserId.make(id());
	const email = `${userId}@proof.example`;
	await database()
		.insert(Db.users)
		.values({
			id: userId,
			email,
			emailVerified: verified ? new Date("2026-01-01T00:00:00Z") : null,
			activeOrganizationId: Organisation.OrganisationId.make(""),
		});
	return { userId, email };
};

const verifiedAt = async (userId: User.UserId) => {
	const [row] = await database()
		.select({ emailVerified: Db.users.emailVerified })
		.from(Db.users)
		.where(eq(Db.users.id, userId));
	return row?.emailVerified ?? null;
};

describe.runIf(Boolean(databaseUrl))(
	"proven emails against a real database",
	() => {
		let pool: Pool;

		beforeAll(async () => {
			if (!databaseUrl) throw new Error("Missing isolated test database URL.");
			const url = new URL(databaseUrl);
			if (
				url.protocol !== "mysql:" ||
				!["127.0.0.1", "localhost", "[::1]"].includes(url.hostname) ||
				!/^\/cap_infra_[a-z0-9_]+$/.test(url.pathname)
			)
				throw new Error("These tests require a session-scoped local database.");
			pool = createPool({ uri: databaseUrl, connectionLimit: 4 });
			fixture.database = drizzle(pool);
		});

		afterAll(async () => {
			await pool?.end();
		});

		it("records Google and OIDC sign-ins only when the provider says the email is verified", async () => {
			for (const provider of ["google", "oidc"]) {
				for (const email_verified of [true, "true"]) {
					const proven = await createUser();
					expect(
						await recordProvenEmail(proven.userId, {
							provider,
							profile: {
								email: proven.email.toUpperCase(),
								email_verified,
							},
						}),
					).toBe(true);
					expect(await verifiedAt(proven.userId)).not.toBeNull();
				}

				for (const email_verified of [false, "false", undefined]) {
					const unproven = await createUser();
					expect(
						await recordProvenEmail(unproven.userId, {
							provider,
							profile: { email: unproven.email, email_verified },
						}),
					).toBe(false);
					expect(await verifiedAt(unproven.userId)).toBeNull();
				}
			}
		});

		it("reads email_verified from the ID token when the event gets the mapped profile", async () => {
			const token = (claims: Record<string, unknown>) =>
				[
					Buffer.from(JSON.stringify({ alg: "RS256" })).toString("base64url"),
					Buffer.from(JSON.stringify(claims)).toString("base64url"),
					"signature",
				].join(".");

			for (const provider of ["google", "oidc"]) {
				const proven = await createUser();
				expect(
					await recordProvenEmail(proven.userId, {
						provider,
						profile: { id: "sub-1", name: "Test", email: proven.email },
						idToken: token({ email: proven.email, email_verified: true }),
					}),
				).toBe(true);
				expect(await verifiedAt(proven.userId)).not.toBeNull();

				const stringVerified = await createUser();
				expect(
					await recordProvenEmail(stringVerified.userId, {
						provider,
						profile: { id: "sub-1", name: "Test", email: stringVerified.email },
						idToken: token({
							email: stringVerified.email,
							email_verified: "true",
						}),
					}),
				).toBe(true);
				expect(await verifiedAt(stringVerified.userId)).not.toBeNull();

				const unprovenTokens = (email: string) => [
					token({ email, email_verified: false }),
					token({ email, email_verified: "false" }),
					token({ email: "someone-else@example.com", email_verified: true }),
					"not-a-token",
					undefined,
				];
				for (const index of unprovenTokens("").keys()) {
					const unproven = await createUser();
					expect(
						await recordProvenEmail(unproven.userId, {
							provider,
							profile: { id: "sub-2", name: "Test", email: unproven.email },
							idToken: unprovenTokens(unproven.email)[index],
						}),
					).toBe(false);
					expect(await verifiedAt(unproven.userId)).toBeNull();
				}
			}
		});

		it("records One Tap with the token email and WorkOS with the validated SSO email", async () => {
			const oneTap = await createUser();
			await recordProvenEmail(oneTap.userId, {
				provider: "google-one-tap",
				profile: undefined,
				oneTapEmail: oneTap.email,
			});
			expect(await verifiedAt(oneTap.userId)).not.toBeNull();

			const sso = await createUser();
			await recordProvenEmail(sso.userId, {
				provider: "workos",
				profile: { email: "spoofed@elsewhere.example" },
				ssoEmail: sso.email,
			});
			expect(await verifiedAt(sso.userId)).not.toBeNull();

			const noIdentity = await createUser();
			await recordProvenEmail(noIdentity.userId, {
				provider: "workos",
				profile: { email: noIdentity.email, email_verified: true },
				ssoEmail: null,
			});
			expect(await verifiedAt(noIdentity.userId)).toBeNull();
		});

		it("ignores providers that do not prove the address", async () => {
			for (const provider of ["apple", "passkey", "trusted-proxy", "email"]) {
				const user = await createUser();
				await recordProvenEmail(user.userId, {
					provider,
					profile: { email: user.email, email_verified: true },
					oneTapEmail: user.email,
					ssoEmail: user.email,
				});
				expect(await verifiedAt(user.userId)).toBeNull();
			}
		});

		it("only marks the stored address the provider proved", async () => {
			const user = await createUser();
			expect(
				await recordProvenEmail(user.userId, {
					provider: "google",
					profile: { email: "other@proof.example", email_verified: true },
				}),
			).toBe(false);
			expect(
				await recordProvenEmail(user.userId, {
					provider: "google-one-tap",
					profile: undefined,
					oneTapEmail: "other@proof.example",
				}),
			).toBe(false);
			expect(await verifiedAt(user.userId)).toBeNull();
		});

		it("keeps an existing verification time", async () => {
			const user = await createUser(true);
			expect(
				await recordProvenEmail(user.userId, {
					provider: "google",
					profile: { email: user.email, email_verified: true },
				}),
			).toBe(false);
			expect((await verifiedAt(user.userId))?.toISOString()).toBe(
				"2026-01-01T00:00:00.000Z",
			);
		});
	},
);
