"use client";

import { useRouter } from "next/navigation";
import { useState } from "react";
import { MAX_UPLOAD_BYTES } from "@/lib/limits";
import { UploadError, uploadVideo } from "@/lib/upload";

const MESSAGES: Record<string, string> = {
	file_too_large: `That file is over ${MAX_UPLOAD_BYTES / 1024 / 1024} MB.`,
	insufficient_credits: "The Cap Infra app is out of credit.",
	out_of_credit: "The Cap Infra app is out of credit.",
	test_video_limit: "The test key has reached its daily limit of test videos.",
	test_video_too_long: "Test videos can be at most two minutes long.",
	signed_out: "Sign in to upload.",
};

type State =
	| { phase: "idle" }
	| { phase: "uploading"; name: string; progress: number }
	| { phase: "failed"; message: string };

export function Uploader() {
	const router = useRouter();
	const [state, setState] = useState<State>({ phase: "idle" });
	const uploading = state.phase === "uploading";

	async function upload(file: File) {
		setState({ phase: "uploading", name: file.name, progress: 0 });
		try {
			const videoId = await uploadVideo(file, (progress) =>
				setState({ phase: "uploading", name: file.name, progress }),
			);
			router.push(`/videos/${encodeURIComponent(videoId)}`);
		} catch (error) {
			const code = error instanceof UploadError ? error.code : "";
			setState({
				phase: "failed",
				message:
					MESSAGES[code] ?? `The upload failed (${code || "network error"}).`,
			});
		}
	}

	return (
		<div className="uploader">
			<label className={uploading ? "drop busy" : "drop"}>
				<input
					type="file"
					accept="video/*"
					disabled={uploading}
					onChange={(event) => {
						const file = event.target.files?.[0];
						event.target.value = "";
						if (file) upload(file);
					}}
				/>
				<span>
					{uploading ? `Uploading ${state.name}` : "Choose a video to upload"}
				</span>
			</label>
			{uploading && (
				<div className="progress">
					<progress value={state.progress} max={1} />
					<span>{Math.floor(state.progress * 100)}%</span>
				</div>
			)}
			{state.phase === "failed" && (
				<p className="error" role="alert">
					{state.message}
				</p>
			)}
		</div>
	);
}
