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

interface ConfirmationDialogProps {
	open: boolean;
	title?: string;
	description?: React.ReactNode;
	icon?: React.JSX.Element;
	confirmLabel?: string;
	cancelLabel?: string;
	confirmVariant?: "destructive" | "primary" | "dark" | "gray" | "outline";
	loading?: boolean;
	onConfirm: () => void;
	onCancel: () => void;
}

export function ConfirmationDialog({
	open,
	title = "Are you sure?",
	description,
	confirmLabel = "Confirm",
	cancelLabel = "Cancel",
	confirmVariant = "dark",
	loading = false,
	onConfirm,
	onCancel,
}: ConfirmationDialogProps) {
	return (
		<Dialog open={open} onOpenChange={(open) => !open && onCancel()}>
			<DialogContent
				className="max-w-md"
				{...(description ? {} : { "aria-describedby": undefined })}
			>
				<DialogHeader>
					<DialogTitle className="[overflow-wrap:anywhere]">
						{title}
					</DialogTitle>
				</DialogHeader>
				{description && (
					<DialogDescription className="p-5 text-body text-fg-2 text-pretty [overflow-wrap:anywhere]">
						{description}
					</DialogDescription>
				)}
				<DialogFooter>
					<Button
						onClick={(e) => {
							e.stopPropagation();
							onCancel();
						}}
						variant="gray"
						size="md"
						disabled={loading}
					>
						{cancelLabel}
					</Button>
					<Button
						onClick={(e) => {
							e.stopPropagation();
							onConfirm();
						}}
						variant={confirmVariant}
						size="md"
						spinner={loading}
						disabled={loading}
						aria-busy={loading || undefined}
					>
						{confirmLabel}
					</Button>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
}
