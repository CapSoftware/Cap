import { errorResponse, getTranscript, startCaptions } from "@/lib/cap";

export async function POST(
	_request: Request,
	ctx: RouteContext<"/api/videos/[id]/captions">,
) {
	const { id } = await ctx.params;
	try {
		const transcript = await startCaptions(id);
		return Response.json({ transcriptId: transcript.id });
	} catch (error) {
		return errorResponse(error);
	}
}

export async function GET(
	request: Request,
	ctx: RouteContext<"/api/videos/[id]/captions">,
) {
	const { id } = await ctx.params;
	const transcriptId = new URL(request.url).searchParams.get("transcript");
	if (!transcriptId) {
		return Response.json({ error: "missing_transcript" }, { status: 400 });
	}
	try {
		const transcript = await getTranscript(transcriptId);
		if (transcript.videoId !== id) {
			return Response.json({ error: "not_found" }, { status: 404 });
		}
		return Response.json({
			status: transcript.status,
			wordCount: transcript.wordCount,
			error: transcript.error?.code ?? null,
		});
	} catch (error) {
		return errorResponse(error);
	}
}
