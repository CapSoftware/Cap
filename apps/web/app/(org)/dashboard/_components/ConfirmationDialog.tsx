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
	description?: string;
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
	icon,
	onConfirm,
	onCancel,
}: ConfirmationDialogProps) {
	return (
		<Dialog open={open} onOpenChange={(open) => !open && onCancel()}>
			<DialogContent
				className="max-w-md"
				{...(description ? {} : { "aria-describedby": undefined })}
			>
				<DialogHeader icon={icon}>
					<DialogTitle>{title}</DialogTitle>
				</DialogHeader>
				{description && (
					<DialogDescription className="px-5 py-4 text-body text-fg-2 text-pretty">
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
						size="sm"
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
						size="sm"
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
