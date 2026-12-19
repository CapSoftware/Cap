import { Organisation } from "@cap/web-domain";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	listSlackInstallations: vi.fn(),
	getSlackInstallationToken: vi.fn(),
}));
const env = vi.hoisted(() => ({ SLACK_MESSAGES_ENABLED: true }));

vi.mock("@/lib/slack/installations", () => mocks);
vi.mock("@cap/env", () => ({ serverEnv: () => env }));

import { sendFirstViewSlackMessage } from "@/lib/slack/first-view";

const organizationId = Organisation.OrganisationId.make("org123");

const installation = (teamId: string, canSendMessages: boolean) => ({
	id: `installation-${teamId}`,
	teamId,
	teamName: teamId,
	canSendMessages,
	createdAt: new Date(),
	updatedAt: new Date(),
});

const json = (body: unknown, status = 200) =>
	new Response(JSON.stringify(body), {
		status,
		headers: { "Content-Type": "application/json" },
	});

const slackApi = (lookup: unknown) =>
	vi.fn(async (url: string | URL | Request, _init?: RequestInit) => {
		const path = new URL(String(url)).pathname;
		if (path === "/api/users.lookupByEmail") return json(lookup);
		if (path === "/api/chat.postMessage") return json({ ok: true });
		throw new Error(`Unexpected Slack call ${path}`);
	});

const send = (fetchImpl: typeof fetch) =>
	sendFirstViewSlackMessage({
		organizationId,
		ownerEmail: "owner@example.com",
		videoName: "Q4 <plan> & notes",
		videoUrl: "https://cap.so/s/video123",
		viewerName: "Anonymous Otter",
		fetchImpl,
	});

const calls = (fetchImpl: ReturnType<typeof slackApi>) =>
	fetchImpl.mock.calls.map(([url, init]) => ({
		path: new URL(String(url)).pathname,
		init: init ?? {},
	}));

beforeEach(() => {
	vi.clearAllMocks();
	env.SLACK_MESSAGES_ENABLED = true;
	mocks.getSlackInstallationToken.mockResolvedValue("xoxb-token");
});

describe("first view Slack message", () => {
	it("messages the owner directly with the Cap link", async () => {
		mocks.listSlackInstallations.mockResolvedValue([installation("T1", true)]);
		const fetchImpl = slackApi({ ok: true, user: { id: "U123" } });

		await send(fetchImpl as unknown as typeof fetch);

		const [lookup, post] = calls(fetchImpl);
		expect(lookup?.path).toBe("/api/users.lookupByEmail");
		expect(String(lookup?.init.body)).toBe("email=owner%40example.com");
		expect(post?.path).toBe("/api/chat.postMessage");
		const body = JSON.parse(String(post?.init.body));
		expect(body).toMatchObject({
			channel: "U123",
			text: 'Your Cap "Q4 &lt;plan&gt; &amp; notes" just got its first view from Anonymous Otter',
			unfurl_links: false,
		});
		expect(body.blocks[0].text.text).toBe(
			"Your Cap *<https://cap.so/s/video123|Q4 &lt;plan&gt; &amp; notes>* just got its first view from *Anonymous Otter*",
		);
		expect(mocks.getSlackInstallationToken).toHaveBeenCalledWith("T1");
	});

	it("sends nothing while Slack messages are turned off", async () => {
		env.SLACK_MESSAGES_ENABLED = false;
		mocks.listSlackInstallations.mockResolvedValue([installation("T1", true)]);
		const fetchImpl = slackApi({ ok: true, user: { id: "U123" } });

		await send(fetchImpl as unknown as typeof fetch);

		expect(fetchImpl).not.toHaveBeenCalled();
		expect(mocks.listSlackInstallations).not.toHaveBeenCalled();
	});

	it("skips workspaces connected before messages were allowed", async () => {
		mocks.listSlackInstallations.mockResolvedValue([installation("T1", false)]);
		const fetchImpl = slackApi({ ok: true, user: { id: "U123" } });

		await send(fetchImpl as unknown as typeof fetch);

		expect(fetchImpl).not.toHaveBeenCalled();
		expect(mocks.getSlackInstallationToken).not.toHaveBeenCalled();
	});

	it("sends nothing when the owner is not in the workspace", async () => {
		mocks.listSlackInstallations.mockResolvedValue([installation("T1", true)]);
		const fetchImpl = slackApi({ ok: false, error: "users_not_found" });

		await send(fetchImpl as unknown as typeof fetch);

		expect(calls(fetchImpl).map((call) => call.path)).toEqual([
			"/api/users.lookupByEmail",
		]);
	});

	it("keeps going when one workspace fails", async () => {
		mocks.listSlackInstallations.mockResolvedValue([
			installation("T1", true),
			installation("T2", true),
		]);
		mocks.getSlackInstallationToken.mockImplementation(async (teamId) => {
			if (teamId === "T1") throw new Error("bad credentials");
			return "xoxb-token";
		});
		vi.spyOn(console, "error").mockImplementation(() => {});
		const fetchImpl = slackApi({ ok: true, user: { id: "U123" } });

		await expect(
			send(fetchImpl as unknown as typeof fetch),
		).resolves.toBeUndefined();

		expect(calls(fetchImpl).map((call) => call.path)).toEqual([
			"/api/users.lookupByEmail",
			"/api/chat.postMessage",
		]);
	});
});
