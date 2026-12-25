import { provideOptionalAuth, Videos } from "@cap/web-backend";
import { Policy, Video } from "@cap/web-domain";
import { Cause, Effect, Exit, Option, Schema } from "effect";
import type { NextRequest } from "next/server";
import * as EffectRuntime from "@/lib/server";
import { getHeaders } from "@/utils/helpers";

export async function GET(request: NextRequest) {
	const { searchParams } = request.nextUrl;
	const videoId = searchParams.get("videoId");
	const origin = request.headers.get("origin") as string;

	if (!videoId)
		return new Response(
			JSON.stringify({
				error: true,
				message: "userId or videoId not supplied",
			}),
			{
				status: 400,
				headers: getHeaders(origin),
			},
		);

	const id = Video.VideoId.make(videoId);

	const exit = await Effect.gen(function* () {
		const videosService = yield* Videos;
		return yield* videosService.getThumbnailURL(id);
	})
		.pipe(provideOptionalAuth, EffectRuntime.runPromiseExit)
		.catch(Exit.die);

	if (Exit.isFailure(exit)) {
		const error = Option.getOrUndefined(Cause.failureOption(exit.cause));
		if (
			Schema.is(Policy.PolicyDeniedError)(error) ||
			Schema.is(Video.VerifyVideoPasswordError)(error)
		) {
			return new Response(
				JSON.stringify({
					error: true,
					message: "No thumbnail found for this video",
				}),
				{
					status: 404,
					headers: getHeaders(origin),
				},
			);
		}

		console.error("[thumbnail] Unexpected error:", Cause.squash(exit.cause));
		return new Response(
			JSON.stringify({
				error: true,
				message: "Error generating thumbnail URL",
			}),
			{
				status: 500,
				headers: getHeaders(origin),
			},
		);
	}

	if (Option.isNone(exit.value)) {
		return new Response(
			JSON.stringify({
				error: true,
				message: "No thumbnail found for this video",
			}),
			{
				status: 404,
				headers: getHeaders(origin),
			},
		);
	}

	return new Response(JSON.stringify({ screen: exit.value.value }), {
		status: 200,
		headers: getHeaders(origin),
	});
}
