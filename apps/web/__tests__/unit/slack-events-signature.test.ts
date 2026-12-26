import type { HttpApi } from "@effect/platform";
import type { Layer as EffectLayer } from "effect";
import { expect, it, vi } from "vitest";
import { POST } from "@/app/api/integrations/slack/events/route";
import { createSlackSignature } from "@/lib/slack/signature";

vi.mock("@/lib/server", async () => {
	const { HttpApiBuilder, HttpServer } = await import("@effect/platform");
	const { Layer } = await import("effect");
	return {
		apiToHandler: (api: EffectLayer.Layer<HttpApi.Api>) =>
			HttpApiBuilder.toWebHandler(Layer.mergeAll(api, HttpServer.layerContext))
				.handler,
	};
});
vi.mock("@/lib/slack/client", () => ({
	sendSlackUnfurl: vi.fn(),
	getSlackConfig: () => ({ signingSecret: "test-signing-secret" }),
}));
vi.mock("@/lib/slack/installations", () => ({
	deleteSlackInstallationByTeamId: vi.fn(),
	getSlackInstallationToken: vi.fn(),
}));
vi.mock("@/lib/public-share-video", () => ({ getPublicShareVideo: vi.fn() }));
vi.mock("@/workflows/slack-event", () => ({ slackEventWorkflow: vi.fn() }));
vi.mock("workflow/api", () => ({ start: vi.fn() }));

it("answers a signed Slack challenge only for the body that Slack signed", async () => {
	const timestamp = String(Math.floor(Date.now() / 1000));
	const body = JSON.stringify({ type: "url_verification", challenge: "hello" });
	const signature = createSlackSignature({
		body,
		timestamp,
		signingSecret: "test-signing-secret",
	});
	const send = (payload: string) =>
		POST(
			new Request("https://example.com/api/integrations/slack/events", {
				method: "POST",
				headers: {
					"content-type": "application/json",
					"x-slack-request-timestamp": timestamp,
					"x-slack-signature": signature,
				},
				body: payload,
			}),
		);
	const accepted = await send(body);
	const refused = await send(body.replace("hello", "other"));
	expect([accepted.status, refused.status]).toEqual([200, 401]);
	expect(await accepted.json()).toEqual({ challenge: "hello" });
	expect(await refused.json()).not.toHaveProperty("challenge");
});
