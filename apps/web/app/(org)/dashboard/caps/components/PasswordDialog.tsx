"use client";

import {
	Button,
	Dialog,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	Input,
} from "@cap/ui";
import type { Video } from "@cap/web-domain";
import { useMutation } from "@tanstack/react-query";
import { useState } from "react";
import { toast } from "sonner";
import {
	removeVideoPassword,
	setVideoPassword,
} from "@/actions/videos/password";
import { getClientErrorMessage } from "@/lib/client-error-message";

interface PasswordDialogProps {
	isOpen: boolean;
	onClose: () => void;
	videoId: Video.VideoId;
	hasPassword: boolean;
	onPasswordUpdated: (protectedStatus: boolean) => void;
}

export const PasswordDialog: React.FC<PasswordDialogProps> = ({
	isOpen,
	onClose,
	videoId,
	hasPassword,
	onPasswordUpdated,
}) => {
	const [password, setPassword] = useState("");

	const updatePassword = useMutation({
		mutationFn: () =>
			setVideoPassword(videoId, password).then((v) => {
				if (v.success) return v.value;
				throw new Error(v.error);
			}),
		onSuccess: (result) => {
			toast.success(result);
			onPasswordUpdated(true);
			onClose();
		},
		onError: (e) => {
			toast.error(
				getClientErrorMessage(e, "Could not save the video password."),
			);
		},
	});

	const removePassword = useMutation({
		mutationFn: () =>
			removeVideoPassword(videoId).then((v) => {
				if (v.success) return v.value;
				throw new Error(v.error);
			}),
		onSuccess: (result) => {
			toast.success(result);
			onPasswordUpdated(false);
			onClose();
		},
		onError: (e) => {
			toast.error(
				getClientErrorMessage(e, "Could not remove the video password."),
			);
		},
	});

	const pending = removePassword.isPending || updatePassword.isPending;
	const canSave = password.trim() !== "" && !pending;

	return (
		<Dialog open={isOpen} onOpenChange={onClose}>
			<DialogContent className="p-0 max-w-md">
				<DialogHeader description="Viewers need this password to watch.">
					<DialogTitle>
						{hasPassword ? "Change password" : "Add a password"}
					</DialogTitle>
				</DialogHeader>
				<form
					onSubmit={(event) => {
						event.preventDefault();
						if (canSave) updatePassword.mutate();
					}}
				>
					<div className="p-5">
						<Input
							type="password"
							name="password"
							aria-label="Password"
							autoComplete="new-password"
							autoFocus
							placeholder={hasPassword ? "New password" : "Password"}
							value={password}
							onChange={(e) => setPassword(e.target.value)}
						/>
					</div>
					<DialogFooter>
						{hasPassword && (
							<Button
								type="button"
								size="md"
								variant="gray"
								className="sm:mr-auto"
								onClick={() => removePassword.mutate()}
								spinner={removePassword.isPending}
								disabled={pending}
							>
								<span className="text-app-danger-text">Remove password</span>
							</Button>
						)}
						<Button
							type="button"
							size="md"
							variant="gray"
							onClick={onClose}
							disabled={pending}
						>
							Cancel
						</Button>
						<Button
							type="submit"
							size="md"
							variant="dark"
							spinner={updatePassword.isPending}
							disabled={!canSave}
						>
							Save
						</Button>
					</DialogFooter>
				</form>
			</DialogContent>
		</Dialog>
	);
};
