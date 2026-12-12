import { createUpload, errorResponse } from "@/lib/cap";
import { pageOrigin } from "@/lib/origin";

export async function POST(request: Request) {
	const { name } = (await request.json().catch(() => ({}))) as {
		name?: unknown;
	};
	try {
		const upload = await createUpload(
			typeof name === "string" && name ? name.slice(0, 255) : "Untitled",
			pageOrigin(request),
		);
		return Response.json({
			videoId: upload.videoId,
			token: upload.token,
			uploadUrl: upload.uploadUrl,
		});
	} catch (error) {
		return errorResponse(error);
	}
}
