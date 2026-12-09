"use client";

import { Trash2 } from "lucide-react";
import { Icon } from "@/components/app-ui/icon";
import { ConfirmationDialog } from "./ConfirmationDialog";

interface DeleteCapsDialogProps {
	open: boolean;
	count: number;
	loading?: boolean;
	onConfirm: () => void;
	onCancel: () => void;
}

/** The one confirmation for deleting Caps, from a card menu, the selection bar or the Delete key. */
export function DeleteCapsDialog({
	open,
	count,
	loading = false,
	onConfirm,
	onCancel,
}: DeleteCapsDialogProps) {
	const single = count === 1;
	const formatted = count.toLocaleString("en-US");

	return (
		<ConfirmationDialog
			open={open}
			icon={<Icon icon={Trash2} size={16} />}
			title={single ? "Delete this Cap?" : `Delete ${formatted} Caps?`}
			description={
				single
					? "Its link stops working and the recording can't be recovered."
					: "Their links stop working and the recordings can't be recovered."
			}
			confirmLabel={
				loading ? "Deleting…" : single ? "Delete" : `Delete ${formatted}`
			}
			cancelLabel="Cancel"
			confirmVariant="destructive"
			loading={loading}
			onConfirm={onConfirm}
			onCancel={onCancel}
		/>
	);
}
