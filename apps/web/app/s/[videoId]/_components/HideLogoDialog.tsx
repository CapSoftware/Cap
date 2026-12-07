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
import { EyeOff } from "lucide-react";
import { Icon } from "@/components/app-ui/icon";

export default function HideLogoDialog({
	open,
	onOpenChange,
	hiding,
	onConfirm,
}: {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	hiding: boolean;
	onConfirm: () => void;
}) {
	return (
		<Dialog
			open={open}
			onOpenChange={(next) => {
				if (hiding) return;
				onOpenChange(next);
			}}
		>
			<DialogContent className="max-w-sm">
				<DialogHeader icon={<Icon icon={EyeOff} size={16} />}>
					<DialogTitle>Hide the Cap logo?</DialogTitle>
				</DialogHeader>
				<DialogDescription className="p-5 text-body text-fg-2">
					It comes off every share link in this workspace. You can turn it back
					on in workspace settings.
				</DialogDescription>
				<DialogFooter>
					<Button
						variant="gray"
						size="sm"
						disabled={hiding}
						onClick={() => onOpenChange(false)}
					>
						Cancel
					</Button>
					<Button
						variant="primary"
						size="sm"
						spinner={hiding}
						disabled={hiding}
						onClick={onConfirm}
					>
						{hiding ? "Hiding…" : "Hide logo"}
					</Button>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
}
