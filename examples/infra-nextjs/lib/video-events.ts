import "server-only";
import type { CapVideo } from "@/lib/cap";
import type { CapEvent } from "@/lib/webhook";

export async function onVideoReady(video: CapVideo, eventId: string) {
	console.log(
		`[cap] ${eventId} video.ready ${video.id} for ${video.externalUserId}: ${video.hlsUrl ?? video.mp4Url}`,
	);
}

export async function onVideoErrored(video: CapVideo, eventId: string) {
	console.log(
		`[cap] ${eventId} video.errored ${video.id} for ${video.externalUserId}: ${video.errorReason}`,
	);
}

export async function handleCapEvent(event: CapEvent) {
	switch (event.type) {
		case "video.ready":
			return onVideoReady(event.data as CapVideo, event.id);
		case "video.errored":
			return onVideoErrored(event.data as CapVideo, event.id);
		case "webhook.test":
			console.log(`[cap] ${event.id} webhook.test received`);
			return;
		default:
			return;
	}
}
