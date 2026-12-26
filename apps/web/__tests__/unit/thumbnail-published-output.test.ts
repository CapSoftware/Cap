import { DatabaseError, Policy, Video } from "@cap/web-domain";
import { Effect, Option } from "effect";
import { NextRequest } from "next/server";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	getThumbnailURL: vi.fn(),
}));

vi.mock("@cap/web-backend", async () => {
	const { Context } = await import("effect");
	return {
		provideOptionalAuth: <T>(value: T) => value,
		Videos: Context.GenericTag("Videos"),
	};
});
vi.mock("@/lib/server", async () => {
	const { Cause, Effect, Exit } = await import("effect");
	const { Videos } = (await import("@cap/web-backend")) as unknown as {
		Videos: import("effect").Context.Tag<
			unknown,
			{
				getThumbnailURL: (
					id: Video.VideoId,
				) => import("effect").Effect.Effect<
					import("effect").Option.Option<string>,
					unknown
				>;
			}
		>;
	};
	return {
		runPromiseExit: <A, E>(effect: import("effect").Effect.Effect<A, E>) =>
			Effect.runPromiseExit(
				Effect.provideService(effect, Videos, {
					getThumbnailURL: (id: Video.VideoId) => mocks.getThumbnailURL(id),
				}),
			).then((exit) => {
				if (Exit.isFailure(exit) && Cause.isDieType(exit.cause))
					throw exit.cause.defect;
				return exit;
			}),
	};
});
vi.mock("@/utils/helpers", () => ({ getHeaders: () => ({}) }));

import { GET } from "@/app/api/thumbnail/route";

const request = () =>
	new NextRequest("https://cap.test/api/thumbnail?videoId=video");

beforeEach(() => {
	vi.resetAllMocks();
});

describe("GET /api/thumbnail", () => {
	it("serves the thumbnail URL returned by Videos.getThumbnailURL", async () => {
		const thumbnailUrl =
			"https://storage.test/owner/video/.recording/outputs/edit-11111111-1111-4111-8111-111111111111/thumbnail.jpg";
		mocks.getThumbnailURL.mockReturnValue(
			Effect.succeed(Option.some(thumbnailUrl)),
		);

		const response = await GET(request());

		expect(response.status).toBe(200);
		expect(await response.json()).toEqual({ screen: thumbnailUrl });
		expect(mocks.getThumbnailURL).toHaveBeenCalledWith(
			Video.VideoId.make("video"),
		);
	});

	it("returns 404 when Videos.getThumbnailURL returns none", async () => {
		mocks.getThumbnailURL.mockReturnValue(Effect.succeed(Option.none()));

		const response = await GET(request());

		expect(response.status).toBe(404);
		expect(await response.json()).toEqual({
			error: true,
			message: "No thumbnail found for this video",
		});
	});

	it("returns 404 when viewing access is denied", async () => {
		mocks.getThumbnailURL.mockReturnValue(
			Effect.fail(new Policy.PolicyDeniedError({})),
		);

		const response = await GET(request());

		expect(response.status).toBe(404);
		expect(await response.json()).toEqual({
			error: true,
			message: "No thumbnail found for this video",
		});
	});

	it("returns 404 when video password verification fails", async () => {
		mocks.getThumbnailURL.mockReturnValue(
			Effect.fail(
				new Video.VerifyVideoPasswordError({
					id: Video.VideoId.make("video"),
					cause: "not-provided",
				}),
			),
		);

		const response = await GET(request());

		expect(response.status).toBe(404);
		expect(await response.json()).toEqual({
			error: true,
			message: "No thumbnail found for this video",
		});
	});

	it.each([
		["storage", new Error("sample-cause"), Effect.fail],
		[
			"database",
			new DatabaseError({ cause: new Error("sample-cause") }),
			Effect.fail,
		],
		["bucket settings", new Error("sample-cause"), Effect.die],
	])("returns 500 and logs an unexpected %s error", async (_, error, stop) => {
		const log = vi.spyOn(console, "error").mockImplementation(() => {});
		mocks.getThumbnailURL.mockReturnValue(stop(error));

		const response = await GET(request());
		const body = await response.text();

		expect(response.status).toBe(500);
		expect(body).not.toContain("sample-cause");
		expect(JSON.parse(body)).toEqual({
			error: true,
			message: "Error generating thumbnail URL",
		});
		expect(log).toHaveBeenCalledWith(expect.any(String), error);
	});
});
