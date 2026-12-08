import { Video } from "@cap/web-domain";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { PublicShareVideo } from "@/lib/public-share-video";
import {
	buildSlackVideoBlock,
	parseSlackEventPayload,
	processSlackEvent,
} from "@/lib/slack/unfurl";

const { webEnv } = vi.hoisted(() => ({
	webEnv: { WEB_URL: "https://cap.so" },
}));

vi.mock("@cap/env", () => ({
	serverEnv: () => webEnv,
}));

const video: PublicShareVideo = {
	id: Video.VideoId.make("abc123"),
	name: "Cap walkthrough",
	ownerId: "owner123",
	ownerName: "Richie",
	isScreenshot: false,
	sourceType: "desktopMP4",
	width: 1920,
	height: 1080,
	duration: 64,
};

const payload = {
	type: "event_callback" as const,
	team_id: "T123",
	event_id: "E123",
	event: {
		type: "link_shared" as const,
		channel: "C123",
		message_ts: "123.456",
		unfurl_id: "U123",
		source: "conversations_history",
		links: [
			{
				domain: "cap.so",
				url: "https://cap.so/s/abc123",
			},
		],
	},
};

describe("Slack video unfurls", () => {
	beforeEach(() => {
		webEnv.WEB_URL = "https://cap.so";
	});

	it("parses link and uninstall events without accepting malformed payloads", () => {
		expect(parseSlackEventPayload(payload)).toEqual(payload);
		expect(
			parseSlackEventPayload({
				type: "event_callback",
				team_id: "T123",
				event: { type: "app_uninstalled" },
			}),
		).toMatchObject({
			type: "event_callback",
			team_id: "T123",
			event: { type: "app_uninstalled" },
		});
		expect(parseSlackEventPayload({ type: "event_callback" })).toBeNull();
	});

	it("builds a Slack-compliant navigation-free video block URL", () => {
		expect(
			buildSlackVideoBlock({
				video,
				shareUrl: "https://cap.so/s/abc123",
				webUrl: "https://cap.so",
			}),
		).toMatchObject({
			type: "video",
			title_url: "https://cap.so/s/abc123",
			video_url: "https://cap.so/embed/abc123?autoplay=true&slack=true",
			thumbnail_url: "https://cap.so/api/video/og?videoId=abc123",
			provider_name: "Cap",
			author_name: "Richie",
		});
	});

	it("unfurls a screenshot as an image of its preview card", async () => {
		const sendUnfurl = vi.fn(async () => undefined);
		await processSlackEvent({
			payload,
			webUrl: "https://cap.so",
			dependencies: {
				deleteInstallation: vi.fn(async () => undefined),
				getInstallationToken: vi.fn(async () => "xoxb-token"),
				getVideo: vi.fn(async () => ({
					...video,
					name: "Pricing table",
					isScreenshot: true,
					thumbnailVersion: "abc",
				})),
				sendUnfurl,
			},
		});

		expect(sendUnfurl).toHaveBeenCalledWith(
			expect.objectContaining({
				unfurls: {
					"https://cap.so/s/abc123": {
						blocks: [
							{
								type: "image",
								title: {
									type: "plain_text",
									text: "Pricing table",
									emoji: true,
								},
								image_url: "https://cap.so/api/video/og?videoId=abc123&v=abc",
								alt_text: "Pricing table",
							},
						],
					},
				},
			}),
		);
	});

	it("keeps video block text within Slack's strict limits", () => {
		const block = buildSlackVideoBlock({
			video: {
				...video,
				name: "V".repeat(250),
				ownerName: "A".repeat(80),
			},
			shareUrl: "https://cap.so/s/abc123",
			webUrl: "https://cap.so",
		});

		expect(block.title.text).toHaveLength(199);
		expect(block.author_name).toHaveLength(49);
	});

	it("publishes only eligible links using the event unfurl locator", async () => {
		const sendUnfurl = vi.fn(async () => undefined);
		await processSlackEvent({
			payload,
			webUrl: "https://cap.so",
			dependencies: {
				deleteInstallation: vi.fn(async () => undefined),
				getInstallationToken: vi.fn(async () => "xoxb-token"),
				getVideo: vi.fn(async () => video),
				sendUnfurl,
			},
		});

		expect(sendUnfurl).toHaveBeenCalledWith({
			token: "xoxb-token",
			event: {
				channel: "C123",
				messageTs: "123.456",
				unfurlId: "U123",
				source: "conversations_history",
			},
			unfurls: {
				"https://cap.so/s/abc123": {
					blocks: [expect.objectContaining({ type: "video" })],
				},
			},
		});
	});

	it("unfurls a share link on the configured self-hosted host", async () => {
		webEnv.WEB_URL = "https://video.example.com";
		const sendUnfurl = vi.fn(async () => undefined);
		await processSlackEvent({
			payload: {
				...payload,
				event: {
					...payload.event,
					links: [
						{
							domain: "video.example.com",
							url: "https://video.example.com/s/abc123",
						},
					],
				},
			},
			webUrl: "https://video.example.com",
			dependencies: {
				deleteInstallation: vi.fn(async () => undefined),
				getInstallationToken: vi.fn(async () => "xoxb-token"),
				getVideo: vi.fn(async () => video),
				sendUnfurl,
			},
		});

		expect(sendUnfurl).toHaveBeenCalledWith({
			token: "xoxb-token",
			event: {
				channel: "C123",
				messageTs: "123.456",
				unfurlId: "U123",
				source: "conversations_history",
			},
			unfurls: {
				"https://video.example.com/s/abc123": {
					blocks: [expect.objectContaining({ type: "video" })],
				},
			},
		});
	});

	it("uses the canonical Cap recording URL for legacy cap.link unfurls", async () => {
		const sendUnfurl = vi.fn(async () => undefined);
		await processSlackEvent({
			payload: {
				...payload,
				event: {
					...payload.event,
					links: [
						{
							domain: "cap.link",
							url: "https://cap.link/abc123",
						},
					],
				},
			},
			webUrl: "https://cap.so",
			dependencies: {
				deleteInstallation: vi.fn(async () => undefined),
				getInstallationToken: vi.fn(async () => "xoxb-token"),
				getVideo: vi.fn(async () => video),
				sendUnfurl,
			},
		});

		expect(sendUnfurl).toHaveBeenCalledWith(
			expect.objectContaining({
				unfurls: {
					"https://cap.link/abc123": {
						blocks: [
							expect.objectContaining({
								title_url: "https://cap.so/s/abc123",
							}),
						],
					},
				},
			}),
		);
	});

	it("still unfurls available videos when another lookup rejects", async () => {
		const warning = vi.spyOn(console, "warn").mockImplementation(() => {});
		const sendUnfurl = vi.fn(async () => undefined);
		const getVideo = vi.fn(async (id: Video.VideoId) => {
			if (id === "unavailable") throw new Error("Video lookup failed");
			return video;
		});
		await processSlackEvent({
			payload: {
				...payload,
				event: {
					...payload.event,
					links: [
						{ domain: "cap.so", url: "https://cap.so/s/unavailable" },
						{ domain: "cap.so", url: "https://cap.so/s/abc123" },
					],
				},
			},
			webUrl: "https://cap.so",
			dependencies: {
				deleteInstallation: vi.fn(async () => undefined),
				getInstallationToken: vi.fn(async () => "xoxb-token"),
				getVideo,
				sendUnfurl,
			},
		});

		expect(getVideo).toHaveBeenCalledTimes(2);
		expect(sendUnfurl).toHaveBeenCalledTimes(1);
		expect(warning).toHaveBeenCalledWith("Slack unfurl video lookup failed", {
			videoId: "unavailable",
			error: expect.any(Error),
		});
		expect(sendUnfurl).toHaveBeenCalledWith(
			expect.objectContaining({
				unfurls: {
					"https://cap.so/s/abc123": {
						blocks: [expect.objectContaining({ type: "video" })],
					},
				},
			}),
		);
		warning.mockRestore();
	});

	it("does not call Slack when every linked video lookup fails", async () => {
		const warning = vi.spyOn(console, "warn").mockImplementation(() => {});
		const sendUnfurl = vi.fn(async () => undefined);
		await processSlackEvent({
			payload,
			webUrl: "https://cap.so",
			dependencies: {
				deleteInstallation: vi.fn(async () => undefined),
				getInstallationToken: vi.fn(async () => "xoxb-token"),
				getVideo: vi.fn(async () => {
					throw new Error("Temporary metadata lookup failure");
				}),
				sendUnfurl,
			},
		});

		expect(sendUnfurl).not.toHaveBeenCalled();
		expect(warning).toHaveBeenCalledWith("Slack unfurl video lookup failed", {
			videoId: "abc123",
			error: expect.any(Error),
		});
		warning.mockRestore();
	});
	it("degrades silently when a link is restricted or the app is not installed", async () => {
		const sendUnfurl = vi.fn(async () => undefined);
		await processSlackEvent({
			payload,
			webUrl: "https://cap.so",
			dependencies: {
				deleteInstallation: vi.fn(async () => undefined),
				getInstallationToken: vi.fn(async () => "xoxb-token"),
				getVideo: vi.fn(async () => null),
				sendUnfurl,
			},
		});
		await processSlackEvent({
			payload,
			webUrl: "https://cap.so",
			dependencies: {
				deleteInstallation: vi.fn(async () => undefined),
				getInstallationToken: vi.fn(async () => null),
				getVideo: vi.fn(async () => video),
				sendUnfurl,
			},
		});
		expect(sendUnfurl).not.toHaveBeenCalled();
	});

	it("removes credentials when Slack reports an uninstall", async () => {
		const deleteInstallation = vi.fn(async () => undefined);
		await processSlackEvent({
			payload: {
				type: "event_callback",
				team_id: "T123",
				event: { type: "app_uninstalled" },
			},
			webUrl: "https://cap.so",
			dependencies: {
				deleteInstallation,
				getInstallationToken: vi.fn(async () => null),
				getVideo: vi.fn(async () => null),
				sendUnfurl: vi.fn(async () => undefined),
			},
		});
		expect(deleteInstallation).toHaveBeenCalledWith("T123");
	});
});
