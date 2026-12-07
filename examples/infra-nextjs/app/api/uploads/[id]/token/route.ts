import { errorResponse, renewUploadToken } from "@/lib/cap";
import { pageOrigin } from "@/lib/origin";

export async function POST(
	request: Request,
	ctx: RouteContext<"/api/uploads/[id]/token">,
) {
	const { id } = await ctx.params;
	try {
		const { token } = await renewUploadToken(id, pageOrigin(request));
		return Response.json({ token });
	} catch (error) {
		return errorResponse(error);
	}
}
