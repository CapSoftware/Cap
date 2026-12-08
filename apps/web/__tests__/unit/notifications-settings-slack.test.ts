// @vitest-environment jsdom

import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	notifications: {} as Record<string, boolean>,
	updatePreferences: vi.fn(),
}));

vi.mock("next/navigation", () => ({
	useRouter: () => ({ refresh: vi.fn() }),
}));
vi.mock("sonner", () => ({ toast: { error: vi.fn() } }));
vi.mock("@/actions/notifications/update-preferences", () => ({
	updatePreferences: mocks.updatePreferences,
}));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		userPreferences: { notifications: mocks.notifications },
	}),
}));
vi.mock("@cap/ui", () => ({
	Switch: ({
		checked,
		onCheckedChange,
		"aria-label": label,
	}: {
		checked: boolean;
		onCheckedChange: () => void;
		"aria-label": string;
	}) =>
		createElement("button", {
			type: "button",
			role: "switch",
			"aria-checked": checked,
			"aria-label": label,
			onClick: onCheckedChange,
		}),
}));

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { NotificationsSettings } from "@/app/(org)/dashboard/settings/notifications/NotificationsSettings";
import { SLACK_RULE_CASES } from "../fixtures/slack-first-view-rule-cases";

let root: Root;
let host: HTMLDivElement;

const render = (slackMessagesEnabled: boolean) =>
	act(async () => {
		root.render(
			createElement(
				QueryClientProvider,
				{ client: new QueryClient() },
				createElement(NotificationsSettings, { slackMessagesEnabled }),
			),
		);
	});

const toggle = (label: string) =>
	host.querySelector<HTMLButtonElement>(
		`[aria-label="${label} notifications"]`,
	);

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	mocks.notifications = {
		pauseComments: false,
		pauseReplies: false,
		pauseViews: true,
		pauseReactions: false,
		pauseAnonViews: true,
	};
	mocks.updatePreferences.mockReset().mockResolvedValue(undefined);
	host = document.createElement("div");
	document.body.append(host);
	root = createRoot(host);
});
afterEach(async () => {
	await act(async () => root.unmount());
	host.remove();
	vi.unstubAllGlobals();
});

describe("First view in Slack setting", () => {
	it("is hidden until Slack messages are turned on", async () => {
		await render(false);

		expect(toggle("First view in Slack")).toBeNull();
		expect(toggle("Views")).not.toBeNull();
	});

	it("follows the view alerts until it is changed", async () => {
		await render(true);

		expect(toggle("First view in Slack")?.getAttribute("aria-checked")).toBe(
			"false",
		);
	});

	it("shows off while either view alert is paused, and turns on in one click", async () => {
		mocks.notifications = { ...mocks.notifications, pauseAnonViews: false };
		await render(true);

		expect(toggle("First view in Slack")?.getAttribute("aria-checked")).toBe(
			"false",
		);
		await act(async () => toggle("First view in Slack")?.click());

		const [{ notifications }] = mocks.updatePreferences.mock.calls[0] ?? [];
		expect(notifications.pauseSlackFirstView).toBe(false);
	});

	it.each(SLACK_RULE_CASES)(
		"shows Slack $slackOn with slack=$pauseSlackFirstView views=$pauseViews anon=$pauseAnonViews",
		async ({ pauseSlackFirstView, pauseViews, pauseAnonViews, slackOn }) => {
			mocks.notifications = {
				...mocks.notifications,
				pauseViews,
				pauseAnonViews,
				...(pauseSlackFirstView === undefined ? {} : { pauseSlackFirstView }),
			};
			await render(true);

			expect(toggle("First view in Slack")?.getAttribute("aria-checked")).toBe(
				String(slackOn),
			);
		},
	);

	it("does not save a Slack choice when another alert changes", async () => {
		await render(true);
		await act(async () => toggle("Comments")?.click());

		expect(mocks.updatePreferences).toHaveBeenCalledOnce();
		const [{ notifications }] = mocks.updatePreferences.mock.calls[0] ?? [];
		expect(notifications.pauseComments).toBe(true);
		expect(JSON.parse(JSON.stringify(notifications))).not.toHaveProperty(
			"pauseSlackFirstView",
		);
	});

	it("saves the Slack choice once it is changed", async () => {
		await render(true);
		await act(async () => toggle("First view in Slack")?.click());

		const [{ notifications }] = mocks.updatePreferences.mock.calls[0] ?? [];
		expect(notifications.pauseSlackFirstView).toBe(false);
		expect(toggle("First view in Slack")?.getAttribute("aria-checked")).toBe(
			"true",
		);
	});
});
