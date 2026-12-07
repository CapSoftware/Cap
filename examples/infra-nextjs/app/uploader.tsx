"use client";

import { useRef, useState } from "react";
import { uploadFile } from "@/lib/upload";

type Video = {
	status: "uploading" | "processing" | "ready" | "errored";
	errorReason: string | null;
	embedUrl: string;
	shareUrl: string;
	width: number | null;
	height: number | null;
	captions: { language: string; url: string }[];
};

type Stage =
	| { kind: "idle" }
	| { kind: "uploading"; progress: number }
	| { kind: "processing" }
	| { kind: "ready"; video: Video }
	| { kind: "failed"; message: string };

type Captions = "off" | "adding" | "on" | "none" | "unavailable";

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function readJson<T>(response: Response): Promise<T> {
	const json = await response.json().catch(() => ({}));
	if (!response.ok) {
		throw new Error(json.message ?? json.error ?? `Error ${response.status}`);
	}
	return json as T;
}

async function waitForVideo(videoId: string, live: () => boolean) {
	const giveUpAt = Date.now() + 15 * 60 * 1000;
	while (Date.now() < giveUpAt && live()) {
		const response = await fetch(`/api/videos/${videoId}`);
		if (response.status !== 429) {
			const video = await readJson<Video>(response);
			if (video.status === "ready" || video.status === "errored") return video;
		}
		await sleep(3000);
	}
	throw new Error("The video is still processing. Try again later.");
}

async function addCaptions(
	videoId: string,
	live: () => boolean,
): Promise<Captions> {
	let transcriptId: string | null = null;
	for (let attempt = 1; attempt <= 10 && !transcriptId && live(); attempt++) {
		const response = await fetch(`/api/videos/${videoId}/captions`, {
			method: "POST",
		});
		if (response.ok) {
			transcriptId = (await response.json()).transcriptId;
		} else if (response.status === 409) {
			await sleep(3000);
		} else {
			return "unavailable";
		}
	}
	if (!transcriptId) return "unavailable";

	const giveUpAt = Date.now() + 10 * 60 * 1000;
	while (Date.now() < giveUpAt && live()) {
		await sleep(3000);
		const transcript = await fetch(
			`/api/videos/${videoId}/captions?transcript=${transcriptId}`,
		).then((response) =>
			readJson<{ status: string; wordCount: number | null }>(response),
		);
		if (transcript.status === "error") return "unavailable";
		if (transcript.status === "complete" && !transcript.wordCount) {
			return "none";
		}
		if (transcript.status === "complete") {
			const video = await fetch(`/api/videos/${videoId}`).then((response) =>
				readJson<Video>(response),
			);
			if (video.captions.length > 0) return "on";
		}
	}
	return "unavailable";
}

const CAPTION_LABELS: Record<Captions, string> = {
	off: "",
	adding: "Adding captions",
	on: "Captions on",
	none: "No speech found, so no captions",
	unavailable: "Captions are not available for this video",
};

export function Uploader() {
	const [stage, setStage] = useState<Stage>({ kind: "idle" });
	const [captions, setCaptions] = useState<Captions>("off");
	const latest = useRef(0);

	async function start(file: File) {
		const run = ++latest.current;
		const live = () => latest.current === run;
		setCaptions("off");
		let videoId: string;
		try {
			setStage({ kind: "uploading", progress: 0 });
			const session = await fetch("/api/uploads", {
				method: "POST",
				headers: { "Content-Type": "application/json" },
				body: JSON.stringify({ name: file.name }),
			}).then((response) =>
				readJson<{ videoId: string; token: string; uploadUrl: string }>(
					response,
				),
			);
			videoId = session.videoId;
			let furthest = 0;
			await uploadFile(file, session, (progress) => {
				furthest = Math.max(furthest, progress);
				if (live()) setStage({ kind: "uploading", progress: furthest });
			});

			if (!live()) return;
			setStage({ kind: "processing" });
			const video = await waitForVideo(videoId, live);
			if (!live()) return;
			if (video.status === "errored") {
				throw new Error(
					video.errorReason ?? "The video could not be processed",
				);
			}
			setStage({ kind: "ready", video });
		} catch (error) {
			if (live()) {
				setStage({
					kind: "failed",
					message: error instanceof Error ? error.message : String(error),
				});
			}
			return;
		}

		setCaptions("adding");
		const result = await addCaptions(videoId, live).catch(
			(): Captions => "unavailable",
		);
		if (live()) setCaptions(result);
	}

	const busy = stage.kind === "uploading" || stage.kind === "processing";

	return (
		<section className="uploader">
			<label className={busy ? "pick busy" : "pick"}>
				<input
					type="file"
					accept="video/*"
					disabled={busy}
					onChange={(event) => {
						const file = event.target.files?.[0];
						event.target.value = "";
						if (file) start(file);
					}}
				/>
				{busy ? "Working" : "Choose a video"}
			</label>

			{stage.kind === "uploading" && (
				<div className="status">
					<progress value={stage.progress} max={1} />
					<span>Uploading {Math.round(stage.progress * 100)}%</span>
				</div>
			)}
			{stage.kind === "processing" && (
				<p className="status">Processing. Short videos take a few seconds.</p>
			)}
			{stage.kind === "failed" && (
				<p className="status error">{stage.message}</p>
			)}
			{stage.kind === "ready" && (
				<>
					<iframe
						key={captions === "on" ? "captions" : "plain"}
						src={
							captions === "on"
								? `${stage.video.embedUrl}?captions=1`
								: stage.video.embedUrl
						}
						title="Your video"
						className="player"
						style={{
							aspectRatio:
								stage.video.width && stage.video.height
									? `${stage.video.width} / ${stage.video.height}`
									: "16 / 9",
						}}
						allow="autoplay"
						allowFullScreen
					/>
					<p className="status">
						<a href={stage.video.shareUrl} target="_blank" rel="noreferrer">
							Share link
						</a>
						{captions !== "off" && <span> · {CAPTION_LABELS[captions]}</span>}
					</p>
				</>
			)}
		</section>
	);
}
