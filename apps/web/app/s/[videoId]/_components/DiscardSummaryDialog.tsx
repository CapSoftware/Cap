"use client";

import {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "@cap/ui";
import { AppButton } from "@/components/app-ui/button";

interface DiscardSummaryDialogProps {
	open: boolean;
	onKeepEditing: () => void;
	onDiscard: () => void;
}

export function DiscardSummaryDialog({
	open,
	onKeepEditing,
	onDiscard,
}: DiscardSummaryDialogProps) {
	return (
		<Dialog
			open={open}
			onOpenChange={(next) => {
				if (!next) onKeepEditing();
			}}
		>
			<DialogContent className="max-w-md">
				<DialogHeader>
					<DialogTitle>Discard changes?</DialogTitle>
				</DialogHeader>
				<DialogDescription className="p-5 text-body text-fg-2">
					Your summary and chapter edits will be lost.
				</DialogDescription>
				<DialogFooter>
					<AppButton variant="secondary" autoFocus onClick={onKeepEditing}>
						Keep editing
					</AppButton>
					<AppButton variant="danger" onClick={onDiscard}>
						Discard
					</AppButton>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
}
