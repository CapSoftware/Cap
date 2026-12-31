import {
	type CapUpload,
	type CapVideoStatus,
	capApi,
	errorResponse,
	videoPath,
} from "@/lib/cap";
import { MAX_UPLOAD_BYTES } from "@/lib/limits";
import { currentUserId } from "@/lib/user";

export async function POST(
	request: Request,
	{ params }: { params: Promise<{ videoId: string }> },
) {
	const userId = await currentUserId();
	if (!userId) return Response.json({ error: "signed_out" }, { status: 401 });

	const origin = request.headers.get("origin");
	if (!origin) {
		return Response.json({ error: "missing_origin" }, { status: 400 });
	}

	const { videoId } = await params;
	try {
		await capApi<CapVideoStatus>("GET", videoPath(videoId, userId, "/status"));
		const renewed = await capApi<CapUpload>(
			"POST",
			`/uploads/${encodeURIComponent(videoId)}/token`,
			{ corsOrigin: origin, maxBytes: MAX_UPLOAD_BYTES },
		);
		return Response.json({ token: renewed.token });
	} catch (error) {
		return errorResponse(error);
	}
}
