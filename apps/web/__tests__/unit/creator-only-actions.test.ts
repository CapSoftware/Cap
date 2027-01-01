import { beforeEach, describe, expect, it, vi } from "vitest";

const state = vi.hoisted(() => ({
	creators: undefined as string | undefined,
	databaseCalls: 0,
}));

vi.mock("server-only", () => ({}));
vi.mock("next/headers", () => ({
	headers: async () => new Headers(),
	cookies: async () => ({ get: () => undefined, getAll: () => [] }),
}));
vi.mock("next/cache", () => ({
	revalidatePath: () => {},
	revalidateTag: () => {},
	unstable_cache: (run: unknown) => run,
}));
vi.mock("workflow/api", () => ({ start: vi.fn() }));
vi.mock("@cap/env", () => ({
	NODE_ENV: "test",
	serverEnv: () => ({
		WEB_URL: "https://cap.so",
		NEXTAUTH_SECRET: "secret",
		DATABASE_ENCRYPTION_KEY: "0".repeat(64),
		CAP_AWS_BUCKET: "bucket",
		CAP_AWS_REGION: "region",
		CAP_CREATOR_EMAILS: state.creators,
	}),
	buildEnv: { NEXT_PUBLIC_WEB_URL: "https://cap.so" },
}));
vi.mock("@cap/database", () => ({
	db: () => {
		state.databaseCalls++;
		throw new Error("reached the database");
	},
}));
vi.mock("@cap/database/auth/auth-options", () => ({
	authOptions: () => ({}),
	getServerSessionWithUser: async () => ({
		session: { user: { id: "user-1" } },
		user: {
			id: "user-1",
			email: "guest@viewer.example",
			activeOrganizationId: "org-1",
			stripeSubscriptionStatus: "active",
		},
	}),
}));

const id = (value: string) => value as never;
const form = (values: Record<string, string | Blob>) => {
	const data = new FormData();
	for (const [name, value] of Object.entries(values)) data.append(name, value);
	return data;
};
const image = () =>
	new File([new Uint8Array(8)], "i.png", { type: "image/png" });

const actions: Record<string, () => Promise<unknown>> = {
	"upload or record a video in the browser": async () =>
		(await import("@/actions/video/upload")).createVideoAndGetUploadUrl({
			orgId: id("org-1"),
		}),
	"upload a video for processing": async () =>
		(
			await import("@/actions/video/create-for-processing")
		).createVideoForServerProcessing({ orgId: id("org-1") }),
	"start processing": async () =>
		(await import("@/actions/video/trigger-processing")).triggerVideoProcessing(
			{
				videoId: id("video-1"),
				rawFileKey: "user-1/video-1/raw-upload.mp4",
			} as never,
		),
	"retry processing": async () =>
		(await import("@/actions/video/retry-processing")).retryVideoProcessing({
			videoId: id("video-1"),
		}),
	"finalize a desktop recording": async () =>
		(
			await import("@/actions/video/finalize-desktop-segments")
		).finalizeDesktopSegmentsRecording({ videoId: id("video-1") }),
	"import from Loom": async () =>
		(await import("@/actions/loom")).importFromLoom({
			loomUrl: "https://www.loom.com/share/0123456789abcdef0123456789abcdef",
			orgId: id("org-1"),
		}),
	"import a Loom CSV": async () =>
		(await import("@/actions/loom")).importFromLoomCsv({
			orgId: id("org-1"),
			rows: [
				{
					rowNumber: 1,
					loomUrl:
						"https://www.loom.com/share/0123456789abcdef0123456789abcdef",
					userEmail: "guest@viewer.example",
				},
			],
		} as never),
	"edit a video": async () =>
		(await import("@/actions/videos/save-edits")).restoreVideoToOriginal(
			id("video-1"),
		),
	"set a thumbnail": async () =>
		(await import("@/actions/videos/custom-thumbnail")).uploadCustomThumbnail(
			form({ videoId: "video-1", image: image() }),
		),
	"edit a transcript": async () =>
		(await import("@/actions/videos/edit-transcript")).editTranscriptEntry(
			id("video-1"),
			1,
			"Text",
		),
	"share a video": async () =>
		(await import("@/actions/caps/share")).shareCap({
			capId: id("video-1"),
			spaceIds: [],
			public: true,
		}),
	"invite a viewer": async () =>
		(await import("@/actions/videos/viewer-invites")).inviteVideoViewer(
			id("video-1"),
			"other@viewer.example",
		),
	"create a space": async () =>
		(await import("@/actions/organization/create-space")).createSpace(
			form({ name: "Space" }),
		),
	"update a space": async () =>
		(await import("@/actions/organization/update-space")).updateSpace(
			form({ id: "space-1", name: "Space" }),
		),
	"publish a collection": async () =>
		(
			await import("@/actions/collections/visibility")
		).setSpaceCollectionVisibility({ spaceId: "space-1", public: true }),
	"set a collection logo": async () =>
		(await import("@/actions/collections/logo")).setCollectionLogo(
			form({ collectionId: "space-1", kind: "space", logo: image() }),
		),
	"upload a space icon": async () =>
		(await import("@/actions/organization/upload-space-icon")).uploadSpaceIcon(
			form({ icon: image() }),
			id("space-1"),
		),
	"add videos to a folder": async () =>
		(await import("@/actions/folders/add-videos")).addVideosToFolder(
			id("folder-1"),
			[id("video-1")],
			id("space-1"),
		),
	"add videos to a space": async () =>
		(await import("@/actions/spaces/add-videos")).addVideosToSpace(
			id("space-1"),
			[id("video-1")],
		),
	"add videos to an organization": async () =>
		(
			await import("@/actions/organizations/add-videos")
		).addVideosToOrganization(id("org-1"), [id("video-1")]),
	"create an organization": async () =>
		(await import("@/components/forms/server")).createOrganization(
			form({ name: "Organization" }),
		),
	"invite organization members": async () =>
		(
			await import("@/actions/organization/send-invites")
		).sendOrganizationInvites(["other@viewer.example"], id("org-1")),
	"connect storage": async () =>
		(
			await import("@/actions/organization/storage")
		).setOrganizationStorageProvider({
			organizationId: id("org-1"),
			provider: "cap",
		} as never),
	"create a CLI key": async () =>
		(
			await import("@/app/(org)/dashboard/settings/account/server")
		).createCliApiKey({ name: "Key", profile: "full", expiresInDays: 30 }),
	"create a developer app": async () =>
		(await import("@/actions/developers/create-app")).createDeveloperApp({
			name: "App",
			environment: "production",
		}),
	"create developer keys": async () =>
		(
			await import("@/actions/developers/regenerate-keys")
		).regenerateDeveloperKeys("app-1"),
	"upload a developer transcript": async () =>
		(
			await import("@/actions/developers/transcripts")
		).createAudioTranscriptUpload("app-1", {
			fileName: "a.mp3",
			contentLength: 10,
		}),
	"create a developer webhook": async () =>
		(await import("@/actions/developers/webhooks")).createInfraWebhook(
			"app-1",
			{ url: "https://hooks.example", events: ["video.ready"] },
		),
};

async function databaseCalls(run: () => Promise<unknown>) {
	state.databaseCalls = 0;
	await run().catch(() => undefined);
	return state.databaseCalls;
}

beforeEach(() => {
	state.creators = undefined;
	vi.spyOn(console, "error").mockImplementation(() => {});
	vi.spyOn(console, "warn").mockImplementation(() => {});
});

describe.each(Object.entries(actions))("%s", (_name, run) => {
	it("is refused before any database access for an account that is not listed", async () => {
		state.creators = "creator.example";
		expect(await databaseCalls(run)).toBe(0);
	});

	it("goes on for a listed account and without a list", async () => {
		state.creators = "guest@viewer.example";
		expect(await databaseCalls(run)).toBeGreaterThan(0);
		state.creators = undefined;
		expect(await databaseCalls(run)).toBeGreaterThan(0);
	});
});
