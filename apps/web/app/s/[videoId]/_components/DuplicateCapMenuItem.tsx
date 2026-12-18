"use client";

import { DropdownMenuItem } from "@cap/ui";
import type { Video } from "@cap/web-domain";
import { useIsMutating } from "@tanstack/react-query";
import { Copy } from "lucide-react";
import { useRouter } from "next/navigation";
import { toast } from "sonner";
import { Icon } from "@/components/app-ui/icon";
import { useEffectMutation, useRpcClient } from "@/lib/EffectRuntime";
import { rejectOnFailure } from "@/lib/effect-react-query";

/**
 * The "Duplicate Cap" row of the owner menu, self-contained so its RPC
 * mutation, and the Effect runtime it drags along, loads only when the menu
 * is actually opened, not on every share-page view.
 */
export default function DuplicateCapMenuItem({
	videoId,
	disabled,
}: {
	videoId: Video.VideoId;
	disabled?: boolean;
}) {
	const rpc = useRpcClient();
	const router = useRouter();

	const duplicateMutation = useEffectMutation({
		mutationKey: ["videoDuplicate", videoId],
		mutationFn: () => rpc.VideoDuplicate(videoId),
	});
	// Read pending state through the cache, not the hook instance: the menu
	// content remounts every time it opens, and a fresh instance would forget
	// an in-flight duplication and allow a second one.
	const isDuplicating =
		useIsMutating({ mutationKey: ["videoDuplicate", videoId] }) > 0;

	return (
		<DropdownMenuItem
			// The menu closes on click, so progress lives in a toast that
			// outlasts it.
			onClick={() => {
				const toastId = toast.loading("Duplicating…");
				duplicateMutation
					.mutateAsync()
					.then(rejectOnFailure)
					.then(
						(newId) =>
							toast.success("Cap duplicated", {
								id: toastId,
								action: {
									label: "Open",
									onClick: () => router.push(`/s/${newId}`),
								},
							}),
						() => toast.error("Couldn't duplicate this Cap", { id: toastId }),
					);
			}}
			disabled={isDuplicating || disabled}
			className="flex items-center gap-2 rounded-lg"
		>
			<Icon icon={Copy} size={14} />
			<span>Duplicate Cap</span>
		</DropdownMenuItem>
	);
}
