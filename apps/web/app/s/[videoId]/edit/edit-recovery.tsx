"use client";

import type { Video } from "@cap/web-domain";
import { useRouter } from "next/navigation";
import { useState, useTransition } from "react";
import { restoreVideoToOriginal } from "@/actions/videos/save-edits";
import { AppButton } from "@/components/app-ui/button";

export function EditRecovery({
	videoId,
	canRestore,
}: {
	videoId: Video.VideoId;
	canRestore: boolean;
}) {
	const router = useRouter();
	const [pending, startTransition] = useTransition();
	const [error, setError] = useState<string>();
	return (
		<main className="flex min-h-screen items-center justify-center bg-app-bg p-6">
			<div className="w-full max-w-md space-y-4 rounded-xl border border-app-line bg-app-surface p-6 shadow-app-sm">
				<h1 className="text-title font-medium text-fg-1">
					Your edit is still processing
				</h1>
				<p className="text-body text-fg-2">
					{canRestore
						? "If this edit could not finish, you can restore the original recording. Your original source is preserved."
						: "You can view the recording while your edit finishes. If processing does not finish, contact support for help."}
				</p>
				{error ? (
					<p role="alert" className="text-body text-app-danger-text">
						{error}
					</p>
				) : null}
				{canRestore ? (
					<AppButton
						variant="primary"
						disabled={pending}
						onClick={() => {
							setError(undefined);
							startTransition(async () => {
								try {
									await restoreVideoToOriginal(videoId);
									router.push(`/s/${videoId}`);
									router.refresh();
								} catch (cause) {
									setError(
										cause instanceof Error
											? cause.message
											: "The original could not be restored. Please try again.",
									);
								}
							});
						}}
					>
						{pending ? "Preparing recovery..." : "Restore original"}
					</AppButton>
				) : null}
				<a
					href={`/s/${videoId}`}
					className="block text-ui text-app-accent-text underline"
				>
					View recording
				</a>
			</div>
		</main>
	);
}
