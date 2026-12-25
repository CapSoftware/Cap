import { notFound } from "next/navigation";
import { Player } from "@/components/player";
import { ShareVideo } from "@/components/share-video";
import { WaitForVideo } from "@/components/wait-for-video";
import { CapApiError, type CapVideo, capApi, videoPath } from "@/lib/cap";
import { currentUserId } from "@/lib/user";

type Video = CapVideo & { captions: { language: string; url: string }[] };

export default async function VideoPage({
	params,
}: {
	params: Promise<{ videoId: string }>;
}) {
	const { videoId } = await params;
	const userId = await currentUserId();
	if (!userId) notFound();

	let video: Video;
	try {
		video = await capApi<Video>("GET", videoPath(videoId, userId));
	} catch (error) {
		if (error instanceof CapApiError && error.status === 404) notFound();
		throw error;
	}

	return (
		<>
			<h1>{video.name}</h1>
			{video.status === "ready" ? (
				<Player
					hlsUrl={video.hlsUrl}
					mp4Url={video.mp4Url}
					posterUrl={video.posterUrl}
					width={video.width}
					height={video.height}
					captions={video.captions}
				/>
			) : video.status === "errored" ? (
				<p className="error">This video could not be processed.</p>
			) : (
				<WaitForVideo videoId={video.id} />
			)}
			{video.status !== "errored" && (
				<ShareVideo shareUrl={video.shareUrl} embedUrl={video.embedUrl} />
			)}
		</>
	);
}
