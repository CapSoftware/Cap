"use client";

import {
	Button,
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "@cap/ui";
import type { Video } from "@cap/web-domain";
import { Trash2 } from "lucide-react";
import { useRouter } from "next/navigation";
import { toast } from "sonner";
import { Icon } from "@/components/app-ui/icon";
import { useEffectMutation, useRpcClient } from "@/lib/EffectRuntime";

/**
 * The owner's delete confirmation, self-contained so its RPC mutation, and
 * the Effect runtime it drags along, loads only once deletion is actually
 * requested, not on every share-page view.
 */
export default function DeleteCapDialog({
	open,
	videoId,
	videoTitle,
	onClose,
}: {
	open: boolean;
	videoId: Video.VideoId;
	videoTitle: string;
	onClose: () => void;
}) {
	const { push } = useRouter();
	const rpc = useRpcClient();

	// A failed delete keeps the dialog open, so the owner can retry or cancel
	// from where they were.
	const deleteMutation = useEffectMutation({
		mutationFn: () => rpc.VideoDelete(videoId),
		onSuccess: () => {
			toast.success("Cap deleted");
			onClose();
			push("/dashboard/caps?page=1");
		},
		onError: () => {
			toast.error("Couldn't delete this Cap. Try again.");
		},
	});
	const deleting = deleteMutation.isPending;

	return (
		<Dialog
			open={open}
			onOpenChange={(next) => {
				if (!next && !deleting) onClose();
			}}
		>
			<DialogContent className="max-w-md">
				<DialogHeader icon={<Icon icon={Trash2} size={16} />}>
					<DialogTitle>Delete this Cap?</DialogTitle>
				</DialogHeader>
				<DialogDescription asChild className="p-5 text-body text-fg-2">
					<div>
						<span className="font-medium break-words line-clamp-2 text-fg-1">
							{videoTitle}
						</span>
						will be deleted with its comments and reactions. You can't undo
						this.
					</div>
				</DialogDescription>
				<DialogFooter>
					<Button
						variant="gray"
						size="sm"
						disabled={deleting}
						onClick={onClose}
					>
						Cancel
					</Button>
					<Button
						variant="destructive"
						size="sm"
						spinner={deleting}
						disabled={deleting}
						onClick={() => deleteMutation.mutate()}
					>
						{deleting ? "Deleting…" : "Delete"}
					</Button>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
}
