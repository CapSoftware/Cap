import {
	buildCanViewLoaded,
	type VideosPolicyDeps,
	type ViewableVideo,
} from "@cap/web-backend";
import {
	CurrentUser,
	type Organisation,
	type Policy,
	type User,
	Video,
} from "@cap/web-domain";
import { Cause, Effect, Exit, Option } from "effect";
import { describe, expect, it } from "vitest";

const VIDEO_ID = "video-exp-1" as Video.VideoId;
const OWNER_ID = "owner-1" as User.UserId;
const OTHER_ID = "viewer-1" as User.UserId;
const ORG_ID = "org-1" as Organisation.OrganisationId;

function makeDeps(
	overrides: {
		orgMembership?: boolean;
		spaceMembership?: boolean;
		viewerGrantEmail?: string;
	} = {},
): VideosPolicyDeps {
	return {
		repo: {
			getById: () => Effect.succeed(Option.none()),
			hasViewerGrant: (_, email) =>
				Effect.succeed(email === overrides.viewerGrantEmail),
			isLinkOpenToAnyone: () => Effect.succeed(false),
		},
		orgsRepo: {
			membershipForVideo: () =>
				Effect.succeed(
					overrides.orgMembership ? [{ membershipId: "mem-1" }] : [],
				),
			allowedEmailDomain: () => Effect.succeed(Option.none()),
		},
		spacesRepo: {
			membershipForVideo: () =>
				Effect.succeed(
					overrides.spaceMembership
						? Option.some({ membershipId: "space-mem-1" })
						: Option.none(),
				),
			passwordsForVideo: () => Effect.succeed([]),
		},
	};
}

function makeUser(id: User.UserId, email: string) {
	return {
		id,
		email,
		activeOrganizationId: ORG_ID,
		iconUrlOrKey: Option.none(),
		stripeCustomerId: Option.none(),
	};
}

async function checkView(
	video: ViewableVideo,
	options: {
		user?: ReturnType<typeof makeUser>;
		orgMembership?: boolean;
		spaceMembership?: boolean;
		viewerGrantEmail?: string;
	} = {},
) {
	const policy = buildCanViewLoaded(makeDeps(options), video, Option.none());
	const effect = options.user
		? Effect.provideService(policy, CurrentUser, options.user)
		: policy;
	const exit = await Effect.runPromiseExit(effect);
	if (Exit.isSuccess(exit)) return { allowed: true as const };
	const failure = Cause.failureOption(exit.cause);
	return {
		allowed: false as const,
		error: Option.getOrUndefined(failure) as
			| Policy.PolicyDeniedError
			| undefined,
	};
}

describe("VideosPolicy link expiration enforcement", () => {
	const baseVideo: ViewableVideo = {
		id: VIDEO_ID,
		ownerId: OWNER_ID,
		orgId: ORG_ID,
		public: true,
	};

	it("allows anonymous access before linkExpiresAt", async () => {
		const result = await checkView({
			...baseVideo,
			linkExpiresAt: new Date(Date.now() + 60 * 60 * 1000),
			linkExpiryAction: "private",
		});
		expect(result.allowed).toBe(true);
	});

	it("immediately denies public access once a private or archive deadline passes, while keeping owner and explicit members", async () => {
		const past = new Date(Date.now() - 5000);

		for (const action of ["private", "archive"] as const) {
			const video: ViewableVideo = {
				...baseVideo,
				linkExpiresAt: Option.some(past),
				linkExpiryAction: Option.some(action),
			};

			const anon = await checkView(video);
			expect(anon.allowed).toBe(false);
			expect(anon.error?.reason).toBe(Video.LINK_EXPIRED_POLICY_REASON);

			const owner = await checkView(video, {
				user: makeUser(OWNER_ID, "owner@cap.so"),
			});
			expect(owner.allowed).toBe(true);

			const member = await checkView(video, {
				user: makeUser(OTHER_ID, "member@cap.so"),
				spaceMembership: true,
			});
			expect(member.allowed).toBe(true);

			const invited = await checkView(video, {
				user: makeUser(OTHER_ID, "guest@example.com"),
				viewerGrantEmail: "guest@example.com",
			});
			expect(invited.allowed).toBe(true);
		}
	});

	it("denies all non-owners once a delete deadline passes, including space members and invited viewers", async () => {
		const video: ViewableVideo = {
			...baseVideo,
			linkExpiresAt: new Date(Date.now() - 5000),
			linkExpiryAction: "delete",
		};

		const member = await checkView(video, {
			user: makeUser(OTHER_ID, "member@cap.so"),
			orgMembership: true,
			spaceMembership: true,
			viewerGrantEmail: "member@cap.so",
		});
		expect(member.allowed).toBe(false);
		expect(member.error?.reason).toBe(Video.LINK_EXPIRED_POLICY_REASON);

		const owner = await checkView(video, {
			user: makeUser(OWNER_ID, "owner@cap.so"),
		});
		expect(owner.allowed).toBe(true);
	});

	it("distinguishes already-expired links from manually private videos", async () => {
		const expiredResult = await checkView({
			...baseVideo,
			public: false,
			linkExpiredAt: new Date(Date.now() - 60_000),
		});
		expect(expiredResult.allowed).toBe(false);
		expect(expiredResult.error?.reason).toBe(Video.LINK_EXPIRED_POLICY_REASON);

		const manualPrivateResult = await checkView({
			...baseVideo,
			public: false,
			linkExpiredAt: null,
		});
		expect(manualPrivateResult.allowed).toBe(false);
		expect(manualPrivateResult.error?.reason).toBeUndefined();
	});
});
