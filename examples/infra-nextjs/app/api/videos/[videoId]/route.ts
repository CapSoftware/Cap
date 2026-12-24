import {
	type CapVideoStatus,
	capApi,
	errorResponse,
	videoPath,
} from "@/lib/cap";
import { currentUserId } from "@/lib/user";

export async function GET(
	_request: Request,
	{ params }: { params: Promise<{ videoId: string }> },
) {
	const userId = await currentUserId();
	if (!userId) return Response.json({ error: "signed_out" }, { status: 401 });

	const { videoId } = await params;
	try {
		const video = await capApi<CapVideoStatus>(
			"GET",
			videoPath(videoId, userId, "/status"),
		);
		return Response.json({
			status: video.status,
			hlsUrl: video.hlsUrl,
			outputs: video.outputs,
		});
	} catch (error) {
		return errorResponse(error);
	}
}
