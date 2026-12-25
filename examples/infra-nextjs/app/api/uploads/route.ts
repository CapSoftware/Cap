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

	const body: unknown = await request.json().catch(() => null);
	const rawName =
		body && typeof body === "object" && "name" in body ? body.name : undefined;
	const name =
		typeof rawName === "string" && rawName.trim()
			? rawName.trim().slice(0, 255)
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
