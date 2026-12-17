import { type CapUpload, capApi, errorResponse } from "@/lib/cap";
import { MAX_UPLOAD_BYTES } from "@/lib/limits";
import { currentUserId } from "@/lib/user";

export async function POST(request: Request) {
	const userId = await currentUserId();
	if (!userId) return Response.json({ error: "signed_out" }, { status: 401 });

	const origin = request.headers.get("origin");
	if (!origin) {
		return Response.json({ error: "missing_origin" }, { status: 400 });
	}

	const body = (await request.json().catch(() => ({}))) as { name?: unknown };
	const name =
		typeof body.name === "string" && body.name.trim()
			? body.name.trim().slice(0, 255)
			: "Untitled";

	try {
		const upload = await capApi<CapUpload>("POST", "/uploads", {
			name,
			userId,
			corsOrigin: origin,
			maxBytes: MAX_UPLOAD_BYTES,
		});
		return Response.json({
			videoId: upload.videoId,
			token: upload.token,
			uploadUrl: upload.uploadUrl,
		});
	} catch (error) {
		return errorResponse(error);
	}
}
