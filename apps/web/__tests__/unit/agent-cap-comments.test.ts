import { readFileSync } from "node:fs";
import { join } from "node:path";
import { Agent, Comment, Organisation, User, Video } from "@cap/web-domain";
import { Schema } from "effect";
import { describe, expect, it } from "vitest";
import {
	type AgentFeedbackRow,
	agentCapabilities,
	agentCapComments,
} from "@/lib/agent-api";

const videoId = Video.VideoId.make("cap_synthetic_1");
const ownerId = User.UserId.make("user_owner");
const viewerId = User.UserId.make("user_viewer");
const webUrl = "https://cap.example";

const settings = {
	disableSummary: false,
	disableChapters: false,
	disableTranscript: false,
	disableComments: false,
	disableReactions: false,
};

const makeCap = ({
	isOwner = true,
	passwordRequired = false,
	disableComments = false,
}: {
	isOwner?: boolean;
	passwordRequired?: boolean;
	disableComments?: boolean;
} = {}): (typeof Agent.AgentCapSummary)["Type"] => ({
	id: videoId,
	shareUrl: `${webUrl}/s/${videoId}`,
	title: "Synthetic",
	aiTitle: null,
	createdAt: "2026-12-17T00:00:00.000Z",
	updatedAt: "2026-12-17T00:00:00.000Z",
	durationMs: 60_000,
	owner: { id: ownerId, name: "Owner" },
	organizationId: Organisation.OrganisationId.make("org_synthetic_1"),
	folderId: null,
	access: isOwner ? "owned" : "shared",
	sharing: { public: true, protected: passwordRequired },
	counts: { comments: 4, reactions: 1 },
	status: {
		id: videoId,
		overall: "ready",
		upload: { status: "complete", reason: null, retryable: false },
		transcript: { status: "complete", reason: null, retryable: false },
		ai: { status: "complete", reason: null, retryable: false },
		updatedAt: "2026-12-17T00:00:00.000Z",
	},
	capabilities: agentCapabilities({
		isOwner,
		hasReadScope: true,
		hasCommentScope: false,
		hasWriteScope: false,
		hasProcessScope: false,
		hasDeleteScope: false,
		passwordRequired,
		transcriptStatus: "COMPLETE",
		hasSummary: true,
		hasChapters: true,
		settings: { ...settings, disableComments },
	}),
});

const row = (
	id: string,
	type: AgentFeedbackRow["type"],
	overrides: Partial<AgentFeedbackRow> = {},
): AgentFeedbackRow => ({
	id: Comment.CommentId.make(id),
	videoId,
	type,
	content: type === "text" ? `Text ${id}` : type === "emoji" ? "👍" : "",
	timestamp: 1.25,
	mediaKey:
		type === "audio" || type === "video"
			? `user_owner/${videoId}/comments/${id}/media.webm`
			: null,
	mediaDuration: type === "audio" || type === "video" ? 3.5 : null,
	parentCommentId: null,
	createdAt: new Date("2026-12-17T00:00:00.000Z"),
	updatedAt: new Date("2026-12-17T00:00:01.000Z"),
	authorId: viewerId,
	authorName: "Viewer",
	...overrides,
});

const feedback = [
	row("c_text", "text"),
	row("c_emoji", "emoji"),
	row("c_audio", "audio"),
	row("c_video", "video", { timestamp: null }),
	row("c_reply", "text", {
		parentCommentId: Comment.CommentId.make("c_text"),
	}),
	row("c_web", "text", { parentCommentId: Comment.CommentId.make("") }),
];

describe("agent Cap comments", () => {
	it("lists text, voice and video comments with links, without reactions", () => {
		const result = agentCapComments({
			cap: makeCap(),
			feedback,
			webUrl,
			requestId: "req_1",
		});

		expect(result.status).toBe("available");
		expect(result.reason).toBeNull();
		expect(result.comments?.map((comment) => comment.id)).toEqual([
			"c_text",
			"c_audio",
			"c_video",
			"c_reply",
			"c_web",
		]);
		expect(result.comments?.[0]).toEqual({
			id: "c_text",
			videoId,
			type: "text",
			content: "Text c_text",
			timestampMs: 1_250,
			durationMs: null,
			parentCommentId: null,
			url: `${webUrl}/s/${videoId}?comment=c_text`,
			mediaUrl: null,
			createdAt: "2026-12-17T00:00:00.000Z",
			updatedAt: "2026-12-17T00:00:01.000Z",
			author: { id: viewerId, name: "Viewer" },
		});
		expect(result.comments?.[1]).toMatchObject({
			type: "audio",
			content: "",
			durationMs: 3_500,
			url: `${webUrl}/s/${videoId}?comment=c_audio`,
			mediaUrl: `${webUrl}/api/storage/object?videoId=${videoId}&key=user_owner%2F${videoId}%2Fcomments%2Fc_audio%2Fmedia.webm`,
		});
		expect(result.comments?.[2]).toMatchObject({
			type: "video",
			timestampMs: null,
			durationMs: 3_500,
		});
		expect(result.comments?.[3]).toMatchObject({
			parentCommentId: "c_text",
			url: `${webUrl}/s/${videoId}?reply=c_reply`,
		});
		expect(result.comments?.[4]).toMatchObject({
			parentCommentId: null,
			url: `${webUrl}/s/${videoId}?comment=c_web`,
		});
		expect(Schema.decodeUnknownSync(Agent.AgentCapComments)(result)).toEqual(
			result,
		);
	});

	it("gives a shared viewer the same comments as the owner", () => {
		const owner = agentCapComments({
			cap: makeCap(),
			feedback,
			webUrl,
			requestId: "req_1",
		});
		const viewer = agentCapComments({
			cap: makeCap({ isOwner: false }),
			feedback,
			webUrl,
			requestId: "req_1",
		});
		expect(viewer).toEqual(owner);
	});

	it("hides comments when the Cap disables them", () => {
		for (const isOwner of [true, false]) {
			expect(
				agentCapComments({
					cap: makeCap({ isOwner, disableComments: true }),
					feedback,
					webUrl,
					requestId: "req_1",
				}),
			).toEqual({
				id: videoId,
				status: "unavailable",
				reason: "CONTENT_DISABLED",
				comments: null,
				requestId: "req_1",
			});
		}
	});

	it("hides comments on a locked password-protected Cap", () => {
		expect(
			agentCapComments({
				cap: makeCap({ isOwner: false, passwordRequired: true }),
				feedback,
				webUrl,
				requestId: "req_1",
			}),
		).toEqual({
			id: videoId,
			status: "unavailable",
			reason: "PASSWORD_REQUIRED",
			comments: null,
			requestId: "req_1",
		});
	});

	it("serves the comments route through the viewable Cap check without storage", () => {
		const contract = readFileSync(
			join(process.cwd(), "../../packages/web-domain/src/Agent.ts"),
			"utf8",
		);
		const route = readFileSync(
			join(process.cwd(), "app/api/v1/[...route]/route.ts"),
			"utf8",
		);
		expect(contract).toContain(
			'HttpApiEndpoint.get("getComments", "/caps/:id/comments")',
		);
		expect(route).toContain('.handle("getComments"');
		const start = route.indexOf(
			'const getComments = Effect.fn("Agent.getComments")',
		);
		expect(start).toBeGreaterThan(-1);
		const body = route.slice(start, route.indexOf("\n});\n", start));
		expect(body).toContain("yield* getViewableCap(videoId)");
		expect(body).toContain("cap.capabilities.comments.allowed");
		expect(body).toContain("getFeedback(videoId)");
		for (const forbidden of [
			"readTranscript",
			"Storage",
			"getObject",
			"getAnalytics",
		]) {
			expect(body).not.toContain(forbidden);
		}
	});
});
