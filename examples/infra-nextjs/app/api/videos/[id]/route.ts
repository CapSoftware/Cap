import { errorResponse, getVideo } from "@/lib/cap";

export async function GET(
	_request: Request,
	ctx: RouteContext<"/api/videos/[id]">,
) {
	const { id } = await ctx.params;
	try {
		const video = await getVideo(id);
		return Response.json({
			status: video.status,
			errorReason: video.errorReason,
			embedUrl: video.embedUrl,
			shareUrl: video.shareUrl,
			width: video.width,
			height: video.height,
			captions: video.captions ?? [],
		});
	} catch (error) {
		return errorResponse(error);
	}
}
