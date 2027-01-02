import { CurrentUser, Organisation, User } from "@cap/web-domain";
import * as HttpServerRequest from "@effect/platform/HttpServerRequest";
import { Effect, Logger, LogLevel, Option } from "effect";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

vi.mock("@cap/database", () => ({ db: () => ({}) }));
vi.mock("@cap/database/organization-pointer", () => ({
	findAccessibleOrganization: async (
		_db: unknown,
		_user: string,
		id: string,
	) => ({
		id,
	}),
	resolveOrCreateActiveOrganization: vi.fn(),
}));
vi.mock("@cap/database/video-sharing-default", () => ({
	getNewVideoPublic: async () => true,
}));
vi.mock("@cap/utils", () => ({ dub: {} }));
vi.mock("@cap/web-backend/src/Storage/index", async () => {
	const { Effect, Option } = await import("effect");
	class Storage extends Effect.Service<Storage>()("Storage", {
		sync: () => ({
			getWritableAccessForUser: () =>
				Effect.succeed({
					bucketId: Option.none(),
					storageIntegrationId: Option.none(),
				}),
		}),
	}) {}
	return { Storage };
});
vi.mock("@cap/web-backend/src/Tinybird/index", async () => {
	const { Effect } = await import("effect");
	class Tinybird extends Effect.Service<Tinybird>()("Tinybird", {
		sync: () => ({}),
	}) {}
	return { Tinybird };
});

const { Videos } = await import("@cap/web-backend/src/Videos/index");
const { VideosPolicy } = await import(
	"@cap/web-backend/src/Videos/VideosPolicy"
);
const { VideosRepo } = await import("@cap/web-backend/src/Videos/VideosRepo");
const { Database } = await import("@cap/web-backend/src/Database");
const { Storage } = await import("@cap/web-backend/src/Storage/index");
const { Tinybird } = await import("@cap/web-backend/src/Tinybird/index");

const orgId = Organisation.OrganisationId.make("org-1");
const user: CurrentUser["Type"] = {
	id: User.UserId.make("user-1"),
	email: "user@example.com",
	activeOrganizationId: orgId,
	iconUrlOrKey: Option.none(),
};

beforeEach(() => {
	vi.useFakeTimers({ toFake: ["Date"], now: new Date("2026-12-27T01:30Z") });
});
afterEach(() => {
	vi.useRealTimers();
});

it("dates a browser recording in the visitor's time zone", async () => {
	const create = vi.fn((_input: { name: string }) =>
		Effect.die(new Error("stop after create")),
	);
	const request = HttpServerRequest.fromWeb(
		new Request("https://cap.test", {
			headers: { "x-vercel-ip-timezone": "America/New_York" },
		}),
	);

	await Effect.flatMap(Videos, (videos) =>
		videos.createInstantRecording({ orgId, folderId: Option.none() }),
	).pipe(
		Effect.provide(Videos.DefaultWithoutDependencies),
		Effect.provideService(VideosRepo, {
			create,
		} as unknown as InstanceType<typeof VideosRepo>),
		Effect.provide([
			VideosPolicy.Default,
			Storage.Default,
			Tinybird.Default,
			Database.Default,
		]),
		Effect.provideService(CurrentUser, user),
		Effect.provideService(HttpServerRequest.HttpServerRequest, request),
		Logger.withMinimumLogLevel(LogLevel.None),
		Effect.runPromiseExit,
	);

	expect(create.mock.calls[0]?.[0].name).toBe(
		"Cap Recording - 26 December 2026",
	);
});
