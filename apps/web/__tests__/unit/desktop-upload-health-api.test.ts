import {
	CurrentUser,
	HttpAuthMiddleware,
	OrganisationId,
	UserId,
} from "@cap/web-domain";
import { HttpApiBuilder, HttpApiError, HttpServer } from "@effect/platform";
import { Effect, Layer, Option } from "effect";
import { describe, expect, it, vi } from "vitest";
import { makeUploadHealthLive } from "../../app/api/desktop/[...route]/upload-health-api";

function handler(
	limited: (account: string, headers: Headers) => Promise<boolean>,
	authenticated = true,
) {
	return HttpApiBuilder.toWebHandler(
		makeUploadHealthLive(limited).pipe(
			Layer.provide(
				Layer.succeed(
					HttpAuthMiddleware,
					authenticated
						? Effect.succeed(
								CurrentUser.of({
									id: UserId.make("fixture-account"),
									email: "fixture@example.invalid",
									activeOrganizationId: OrganisationId.make("fixture-org"),
									iconUrlOrKey: Option.none(),
								}),
							)
						: Effect.fail(new HttpApiError.Unauthorized()),
				),
			),
			Layer.merge(HttpServer.layerContext),
		),
	);
}

describe("desktop upload health HttpApi", () => {
	it("uses the authenticated account and streams an allowed body", async () => {
		const accounts: string[] = [];
		const app = handler(async (account) => {
			accounts.push(account);
			return false;
		});
		try {
			const response = await app.handler(
				new Request("http://localhost/api/desktop/upload-health", {
					method: "POST",
					body: "synthetic-video",
				}),
			);
			expect(response.status).toBe(200);
			expect(await response.json()).toEqual({ receivedBytes: 15 });
			expect(accounts).toEqual(["fixture-account"]);
			expect(response.headers.get("cache-control")).toBe("no-store");
		} finally {
			await app.dispose();
		}
	});

	it.each([
		["14", 400, "Probe body length mismatch"],
		["16", 400, "Probe body length mismatch"],
		["524289", 413, "Probe payload is too large"],
	] as const)("rejects a 15-byte probe declaring %s bytes with %i", async (length, status, error) => {
		const app = handler(async () => false);
		try {
			const response = await app.handler(
				new Request("http://localhost/api/desktop/upload-health", {
					method: "POST",
					headers: { "content-length": length },
					body: "synthetic-video",
				}),
			);
			expect(response.status).toBe(status);
			expect(await response.json()).toEqual({ error });
			expect(response.headers.get("cache-control")).toBe("no-store");
		} finally {
			await app.dispose();
		}
	});

	it("rejects limited accounts before acquiring a body reader", async () => {
		const app = handler(async () => true);
		const request = new Request("http://localhost/api/desktop/upload-health", {
			method: "POST",
			body: "synthetic-video",
		});
		if (!request.body) throw new Error("Fixture body missing");
		const reader = vi.spyOn(request.body, "getReader");
		try {
			const response = await app.handler(request);
			expect(response.status).toBe(429);
			expect(response.headers.get("retry-after")).toBe("60");
			expect(reader).not.toHaveBeenCalled();
		} finally {
			reader.mockRestore();
			await app.dispose();
		}
	});

	it("rejects unsigned callers before quota or body processing", async () => {
		const limited = vi.fn(async () => false);
		const app = handler(limited, false);
		try {
			const response = await app.handler(
				new Request("http://localhost/api/desktop/upload-health", {
					method: "POST",
					body: "synthetic-video",
				}),
			);
			expect(response.status).toBe(401);
			expect(limited).not.toHaveBeenCalled();
		} finally {
			await app.dispose();
		}
	});
});
