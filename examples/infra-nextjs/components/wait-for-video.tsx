"use client";

import { useRouter } from "next/navigation";
import { useEffect, useState } from "react";

type Status = {
	status: "uploading" | "processing" | "ready" | "errored";
	hlsUrl: string | null;
	outputs: { hls: string; mp4: string };
};

export function WaitForVideo({ videoId }: { videoId: string }) {
	const router = useRouter();
	const [failed, setFailed] = useState(false);

	useEffect(() => {
		let stopped = false;
		let timer: ReturnType<typeof setTimeout> | undefined;
		let delay = 3000;
		let readyChecks = 0;
		const giveUpAt = Date.now() + 15 * 60 * 1000;

		const check = async () => {
			let wait = delay;
			try {
				const response = await fetch(
					`/api/videos/${encodeURIComponent(videoId)}`,
					{
						cache: "no-store",
					},
				);
				if (response.status === 429) {
					wait = (Number(response.headers.get("Retry-After")) || 10) * 1000;
				} else if (response.ok) {
					const video = (await response.json()) as Status;
					const hlsDone = video.hlsUrl || video.outputs.hls !== "processing";
					if (
						video.status === "errored" ||
						(video.status === "ready" && (hlsDone || ++readyChecks > 3))
					) {
						router.refresh();
						return;
					}
				} else {
					setFailed(true);
					return;
				}
			} catch {}
			if (stopped) return;
			if (Date.now() > giveUpAt) {
				setFailed(true);
				return;
			}
			timer = setTimeout(check, wait);
			delay = Math.min(delay * 1.5, 15000);
		};

		timer = setTimeout(check, delay);
		return () => {
			stopped = true;
			clearTimeout(timer);
		};
	}, [videoId, router]);

	return (
		<div className="processing" aria-live="polite">
			{failed
				? "Could not check the video. Reload to try again."
				: "Processing. This page updates when the video is ready."}
		</div>
	);
}
