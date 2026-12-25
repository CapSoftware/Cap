import { agentApiAuthorizationCodes, users } from "@cap/database/schema";
import type { MySql2Database } from "drizzle-orm/mysql2";
import { Children, isValidElement, type ReactNode } from "react";
import { expect, it, vi } from "vitest";
import { withTestDatabase } from "./test-database";

let db: MySql2Database;
const firewall = vi.hoisted(() => vi.fn());
vi.mock("@vercel/firewall", () => ({ checkRateLimit: firewall }));
vi.mock("@cap/database", () => ({ db: () => db }));
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => ({
		id: "sample-user",
		email: "sample@example.test",
		authSessionVersion: 0,
	}),
}));
vi.mock("@cap/ui", () => ({ Logo: () => null }));
vi.mock("@/lib/tor-exit-gate", () => ({
	shouldRefuseTorExit: async () => false,
}));
vi.mock("next/navigation", () => ({
	redirect: (url: string) => {
		throw Error(new URL(url).searchParams.has("code") ? "issued" : "no code");
	},
}));
vi.mock("next/headers", () => ({ headers: async () => new Headers() }));

import page from "@/app/cli/authorize/page";

function find(node: ReactNode): ((f: FormData) => Promise<void>) | undefined {
	if (
		!isValidElement<{
			action?: (f: FormData) => Promise<void>;
			children?: ReactNode;
		}>(node)
	)
		return;
	if (node.type === "form") return node.props.action;
	return Children.toArray(node.props.children).map(find).find(Boolean);
}
it("approves requests for the local test user and enforces the window", async () =>
	withTestDatabase(async (database) => {
		db = database;
		await db
			.insert(users)
			.values({ id: "sample-user", email: "sample@example.test" });
		vi.stubEnv("NODE_ENV", "production");
		const params = {
			client_id: "cap-cli",
			redirect_uri: "http://127.0.0.1:34567/callback",
			response_type: "code",
			state: "s".repeat(43),
			code_challenge: "a".repeat(43),
			code_challenge_method: "S256",
			scope: "caps:read",
		};
		const form = find(await page({ searchParams: Promise.resolve(params) }));
		if (!form) throw Error("form unavailable");
		const data = new FormData();
		for (const [key, value] of Object.entries({
			clientId: params.client_id,
			redirectUri: params.redirect_uri,
			state: params.state,
			codeChallenge: params.code_challenge,
			scope: params.scope,
		}))
			data.set(key, value);
		const submit = async () => {
			try {
				await form(data);
				return "no redirect";
			} catch (e) {
				if (!(e instanceof Error)) return "unknown";
				if (e.message === "issued") return "issued";
				return e.message.startsWith("Too many") ? "Too many" : "other";
			}
		};
		vi.stubEnv("VERCEL", undefined);
		firewall.mockResolvedValue({ rateLimited: true, error: "blocked" });
		const local = [];
		for (let i = 0; i < 11; i++) local.push(await submit());
		const count = async () =>
			(
				await db
					.select({ id: agentApiAuthorizationCodes.id })
					.from(agentApiAuthorizationCodes)
			).length;
		const localCalls = firewall.mock.calls.length;
		const localCount = await count();
		vi.stubEnv("VERCEL", "1");
		const blocked = await submit();
		firewall.mockResolvedValue({ rateLimited: false });
		const allowed = await submit();
		console.log(
			"PROOF",
			JSON.stringify({
				local,
				localCalls,
				localCount,
				blocked,
				allowed,
				cloudCalls: firewall.mock.calls.length - localCalls,
				total: await count(),
			}),
		);
		expect(localCount).toBe(10);
		expect(local.at(-1)).toMatch(/Too many/);
		expect(localCalls).toBe(0);
		expect(blocked).toMatch(/Too many/);
		expect(allowed).toBe("issued");
	}));
