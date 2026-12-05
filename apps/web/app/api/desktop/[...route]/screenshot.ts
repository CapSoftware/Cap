import { db } from "@cap/database";
import { videos } from "@cap/database/schema";
import { Video } from "@cap/web-domain";
import { and, eq } from "drizzle-orm";
import { Option } from "effect";
import { Hono } from "hono";
import { z } from "zod";
import { invalidateReplacedScreenshot } from "@/lib/desktop-reupload";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";
import { zValidator } from "@/utils/zod-validator";
import { withAuth } from "../../utils";

export const app = new Hono().use(withAuth);

app.post(
	"/replaced",
	zValidator("json", z.object({ videoId: z.string().min(1) })),
	async (c) => {
		const user = c.get("user");
		const videoId = Video.VideoId.make(c.req.valid("json").videoId);

		if (
			await isRateLimited(RATE_LIMIT_IDS.DESKTOP_SCREENSHOT_REPLACED, {
				headers: c.req.raw.headers,
				key: `desktop-screenshot-replaced:${user.id}`,
			})
		) {
			return c.json({ error: true, code: "rate_limited" }, { status: 429 });
		}

		try {
			const [video] = await db()
				.select({
					id: videos.id,
					ownerId: videos.ownerId,
					isScreenshot: videos.isScreenshot,
					bucket: videos.bucket,
					storageIntegrationId: videos.storageIntegrationId,
				})
				.from(videos)
				.where(and(eq(videos.id, videoId), eq(videos.ownerId, user.id)));

			if (!video)
				return c.json(
					{ error: true, message: "Video not found" },
					{ status: 404 },
				);
			if (!video.isScreenshot)
				return c.json(
					{ error: true, message: "Not a screenshot" },
					{ status: 400 },
				);

			const invalidated = await invalidateReplacedScreenshot({
				id: video.id,
				ownerId: video.ownerId,
				bucketId: Option.fromNullable(video.bucket),
				storageIntegrationId: Option.fromNullable(video.storageIntegrationId),
			});
			return c.json({ invalidated });
		} catch (error) {
			console.error("Error in screenshot replaced endpoint:", error);
			return c.json({ error: "Internal server error" }, { status: 500 });
		}
	},
);
