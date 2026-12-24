import { type CurrentUser, Organisation, User, Video } from "@cap/web-domain";
import { Effect, Option } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	query: vi.fn(),
	user: null as unknown,
	video: null as Record<string, unknown> | null,
	organization: {} as Record<string, unknown>,
	spaces: [] as {
		settings?: Record<string, boolean>;
		password?: string;
	}[],
	spaceMember: false,
	organizationMember: false,
	viewerInvited: false,
	verifiedPasswords: [] as string[],
	ownerIsPro: true,
	overLinkLimit: false,
}));

vi.mock("@cap/database", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	return { db: () => drizzle(mocks.query) };
});
vi.mock("@cap/env", () => ({ serverEnv: () => ({}) }));
vi.mock("@cap/utils", async () => {
	const { isEmailAllowedByRestriction } = await import(
		"../../../../packages/utils/src/helpers"
	);
	return {
		dub: {},
		isEmailAllowedByRestriction,
		userIsPro: () => mocks.ownerIsPro,
	};
});
vi.mock("@cap/web-backend", async () => {
	const { Effect, Logger, LogLevel } = await import("effect");
	const { CurrentUser, Video } = await import("@cap/web-domain");
	const { VideosPolicy } = await import(
		"@cap/web-backend/src/Videos/VideosPolicy"
	);
	const { VideosRepo } = await import("@cap/web-backend/src/Videos/VideosRepo");
	const { Database } = await import("@cap/web-backend/src/Database");
	const { resolveEffectiveVideoRules } = await import(
		"../../../../packages/web-backend/src/Videos/EffectiveVideoRules"
	);
	return {
		resolveEffectiveVideoRules,
		provideOptionalAuth: <A, E, R>(app: Effect.Effect<A, E, R>) =>
			(mocks.user
				? app.pipe(
						Effect.provideService(
							CurrentUser,
							mocks.user as CurrentUser["Type"],
						),
					)
				: app
			).pipe(
				Effect.provide([
					VideosPolicy.Default,
					VideosRepo.Default,
					Database.Default,
				]),
				Effect.provideService(Video.VideoPasswordAttachment, {
					passwords: mocks.verifiedPasswords,
				}),
				Logger.withMinimumLogLevel(LogLevel.None),
			),
	};
});
vi.mock("@/lib/server", () => ({
	runPromise: Effect.runPromise,
	runPromiseExit: Effect.runPromiseExit,
}));
vi.mock("@/lib/shareable-link-quota", () => ({
	isVideoOverShareableLinkLimit: async () => mocks.overLinkLimit,
}));

const { getNoteTranscript } = await import(
	"@/actions/videos/get-note-transcript"
);

const TURN_TEXT = "TURN-TEXT-the-board-has-not-been-told";
const turns = [{ speaker: "Sam", startMs: 1000, text: TURN_TEXT }];
const videoId = Video.VideoId.make("note-1");
const member = (id: string, email: string): CurrentUser["Type"] => ({
	id: User.UserId.make(id),
	email,
	activeOrganizationId: Organisation.OrganisationId.make("another-org"),
	iconUrlOrKey: Option.none(),
});
const stranger = member("stranger", "stranger@elsewhere.test");

function project(sql: string, tables: Record<string, Record<string, unknown>>) {
	return sql
		.slice(sql.indexOf("select ") + "select ".length, sql.indexOf(" from "))
		.split(", ")
		.map((column) => {
			const match = /^`(\w+)`\.`(\w+)`$/.exec(column);
			if (!match) throw new Error(`Unexpected projection: ${column}`);
			return tables[match[1] ?? ""]?.[match[2] ?? ""] ?? null;
		});
}

function reply(sql: string) {
	if (sql.includes("from `videos` inner join `users`"))
		return mocks.video
			? [
					project(sql, {
						videos: mocks.video,
						organizations: mocks.organization,
						users: {},
					}),
				]
			: [];
	if (sql.includes("from `videos` inner join `organizations`"))
		return [
			[mocks.video?.settings ?? null, mocks.organization.settings ?? null],
		];
	if (sql.includes("from `space_videos` inner join `spaces`"))
		return mocks.spaces.map((space, index) =>
			sql.includes("inner join `organizations`")
				? [
						`space-${index}`,
						`Space ${index}`,
						"org",
						null,
						space.settings ?? null,
						space.password ? 1 : 0,
					]
				: [`space-${index}`, `Space ${index}`, space.password ?? null],
		);
	if (sql.includes("from `shared_videos`")) return [];
	if (sql.includes("from `space_members`"))
		return mocks.spaceMember ? [["space-membership"]] : [];
	if (sql.includes("from `organization_members`"))
		return mocks.organizationMember ? [["organization-membership"]] : [];
	if (sql.includes("from `video_viewer_grants`"))
		return mocks.viewerInvited ? [["grant"]] : [];
	if (sql.includes("from `organizations`"))
		return [[mocks.organization.allowedEmailDomain ?? null]];
	if (sql.includes("from `video_notes`")) return [[turns]];
	throw new Error(`Unexpected query: ${sql}`);
}

const transcriptReads = () =>
	mocks.query.mock.calls.filter(([sql]) =>
		(sql as string).includes("`video_notes`"),
	).length;

async function expectRefused() {
	const result = await getNoteTranscript(videoId);
	expect(result).toEqual({ success: false });
	expect(JSON.stringify(result)).not.toContain(TURN_TEXT);
	expect(transcriptReads()).toBe(0);
}

async function expectTurns() {
	await expect(getNoteTranscript(videoId)).resolves.toEqual({
		success: true,
		turns,
	});
	expect(transcriptReads()).toBe(1);
}

beforeEach(() => {
	mocks.user = null;
	mocks.video = {
		id: videoId,
		ownerId: "owner",
		orgId: "org",
		public: 1,
		password: null,
		createdAt: "2026-11-20 10:00:00",
		isScreenshot: 0,
		isNote: 1,
		settings: null,
	};
	mocks.organization = { settings: null, tombstoneAt: null };
	mocks.spaces = [];
	mocks.spaceMember = false;
	mocks.organizationMember = false;
	mocks.viewerInvited = false;
	mocks.verifiedPasswords = [];
	mocks.ownerIsPro = true;
	mocks.overLinkLimit = false;
	mocks.query.mockReset();
	mocks.query.mockImplementation(async (sql: string) => ({
		rows: reply(sql),
	}));
});

describe("note transcript loader", () => {
	it("returns the turns of a public note to a signed-out viewer", async () => {
		await expectTurns();
	});

	it("returns the turns of a private note to its owner", async () => {
		mocks.video = { ...mocks.video, public: 0 };
		mocks.user = member("owner", "owner@example.com");
		await expectTurns();
	});

	it("refuses a private note", async () => {
		mocks.video = { ...mocks.video, public: 0 };
		await expectRefused();

		mocks.user = stranger;
		await expectRefused();
	});

	it("returns a private note to an invited viewer", async () => {
		mocks.video = { ...mocks.video, public: 0 };
		mocks.user = stranger;
		mocks.viewerInvited = true;
		await expectTurns();
	});

	it("refuses a password note until its password is verified", async () => {
		mocks.video = { ...mocks.video, password: "stored-hash" };
		await expectRefused();

		mocks.verifiedPasswords = ["another-hash"];
		await expectRefused();

		mocks.verifiedPasswords = ["stored-hash"];
		await expectTurns();
	});

	it("refuses a note in a password space until that password is verified", async () => {
		mocks.spaces = [{ password: "space-hash" }];
		await expectRefused();

		mocks.verifiedPasswords = ["space-hash"];
		await expectTurns();
	});

	it("refuses a note that is over the owner's free link allowance", async () => {
		mocks.ownerIsPro = false;
		mocks.overLinkLimit = true;
		await expectRefused();

		mocks.user = member("owner", "owner@example.com");
		await expectRefused();
	});

	it("does not apply the link allowance to a Pro owner", async () => {
		mocks.overLinkLimit = true;
		await expectTurns();
	});

	it.each([
		[
			"the cap",
			() => {
				mocks.video = {
					...mocks.video,
					settings: { disableTranscript: true },
				};
			},
		],
		[
			"the organization",
			() => {
				mocks.organization = {
					...mocks.organization,
					settings: { disableTranscript: true },
				};
			},
		],
		[
			"a space",
			() => {
				mocks.spaces = [{ settings: { disableTranscript: true } }];
			},
		],
	])("refuses when %s turns the transcript off", async (_source, arrange) => {
		arrange();
		await expectRefused();

		mocks.user = member("owner", "owner@example.com");
		await expectRefused();
	});

	it("refuses a note shared only to a space the viewer is not in", async () => {
		mocks.video = { ...mocks.video, public: 0 };
		mocks.spaces = [{}];
		await expectRefused();

		mocks.user = stranger;
		await expectRefused();

		mocks.spaceMember = true;
		await expectTurns();
	});

	it("applies the organization's email restriction", async () => {
		mocks.organization = {
			...mocks.organization,
			allowedEmailDomain: "example.com",
		};
		await expectRefused();

		mocks.user = stranger;
		await expectRefused();

		mocks.user = member("colleague", "colleague@example.com");
		await expectTurns();
	});

	it("refuses a deleted note", async () => {
		mocks.video = null;
		await expectRefused();
	});

	it("refuses a note whose organization was deleted", async () => {
		mocks.organization = {
			...mocks.organization,
			tombstoneAt: "2026-11-21 09:00:00",
		};
		await expectRefused();
	});

	it("refuses a cap that is not a note", async () => {
		mocks.video = { ...mocks.video, isNote: 0 };
		await expectRefused();
	});

	it("refuses a malformed id without a query", async () => {
		for (const value of ["", null, ["note-1"], { id: "note-1" }]) {
			await expect(
				getNoteTranscript(value as unknown as Video.VideoId),
			).resolves.toEqual({ success: false });
		}
		expect(mocks.query).not.toHaveBeenCalled();
	});
});
