"use client";

import {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "@cap/ui";
import { useRef } from "react";
import { AppButton } from "@/components/app-ui/button";

export function DeleteCommentDialog({
	open,
	onOpenChange,
	onConfirm,
}: {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	onConfirm: () => void;
}) {
	const cancelRef = useRef<HTMLButtonElement>(null);

	return (
		<Dialog open={open} onOpenChange={onOpenChange}>
			<DialogContent
				className="max-w-sm"
				// Cancel takes focus so a stray Enter never deletes.
				onOpenAutoFocus={(event) => {
					event.preventDefault();
					cancelRef.current?.focus();
				}}
			>
				<DialogHeader>
					<DialogTitle>Delete comment?</DialogTitle>
				</DialogHeader>
				<DialogDescription className="px-5 py-4 text-body text-fg-2">
					This removes it for everyone.
				</DialogDescription>
				<DialogFooter>
					<AppButton
						ref={cancelRef}
						variant="ghost"
						onClick={() => onOpenChange(false)}
					>
						Cancel
					</AppButton>
					<AppButton
						variant="danger"
						onClick={() => {
							onOpenChange(false);
							onConfirm();
						}}
					>
						Delete
					</AppButton>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
}
