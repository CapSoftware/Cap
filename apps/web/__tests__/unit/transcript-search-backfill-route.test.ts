import type { HttpApi } from "@effect/platform";
import type { Layer as EffectLayer } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({ start: vi.fn() }));

vi.mock("workflow/api", () => ({ start: mocks.start }));
vi.mock("@/workflows/backfill-transcript-search", () => ({
	backfillTranscriptSearchWorkflow: "backfill-workflow",
}));

type ApiLayer = EffectLayer.Layer<HttpApi.Api>;

vi.mock("@/lib/server", async () => {
	const { HttpApiBuilder, HttpServer } = await import("@effect/platform");
	const { Layer } = await import("effect");
	return {
		apiToHandler: (api: ApiLayer) => {
			const { handler } = HttpApiBuilder.toWebHandler(
				Layer.mergeAll(api, HttpServer.layerContext),
			);
			return (request: Request) => handler(request);
		},
	};
});

const requestBackfill = async (authorization?: string, query = "") => {
	const { POST } = await import(
		"@/app/api/internal/transcript-search/backfill/route"
	);
	return POST(
		new Request(
			`https://localhost/api/internal/transcript-search/backfill${query}`,
			{ method: "POST", headers: authorization ? { authorization } : {} },
		),
	);
};

describe("transcript search backfill route", () => {
	beforeEach(() => {
		vi.stubEnv("CRON_SECRET", "test-cron-secret");
		mocks.start.mockReset();
		mocks.start.mockResolvedValue({ runId: "run_123" });
	});

	it("rejects a missing or wrong secret without starting the workflow", async () => {
		expect((await requestBackfill()).status).toBe(401);
		expect((await requestBackfill("Bearer wrong-cron-secret")).status).toBe(
			401,
		);
		expect((await requestBackfill("Bearer test-cron-secre")).status).toBe(401);
		expect(mocks.start).not.toHaveBeenCalled();
	});

	it("fails closed when the secret is not configured", async () => {
		vi.stubEnv("CRON_SECRET", "");

		expect((await requestBackfill("Bearer ")).status).toBe(500);
		expect(mocks.start).not.toHaveBeenCalled();
	});

	it("starts the workflow from the beginning", async () => {
		const response = await requestBackfill("Bearer test-cron-secret");

		expect(response.status).toBe(200);
		expect(await response.json()).toEqual({ success: true, runId: "run_123" });
		expect(mocks.start).toHaveBeenCalledWith("backfill-workflow", [{}]);
	});

	it("resumes from a cursor", async () => {
		const response = await requestBackfill(
			"Bearer test-cron-secret",
			"?cursor=abc123def456ghi",
		);

		expect(response.status).toBe(200);
		expect(mocks.start).toHaveBeenCalledWith("backfill-workflow", [
			{ cursor: "abc123def456ghi" },
		]);
	});
});
