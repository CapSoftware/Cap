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
import { Lock } from "lucide-react";
import { useState } from "react";
import { toast } from "sonner";
import {
	removeVideoPassword,
	setVideoPassword,
} from "@/actions/videos/password";
import { Icon } from "@/components/app-ui/icon";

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
			toast.error(e.message);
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
			toast.error(e.message);
		},
	});

	const pending = removePassword.isPending || updatePassword.isPending;
	const canSave = password.trim() !== "" && !pending;

	return (
		<Dialog open={isOpen} onOpenChange={onClose}>
			<DialogContent className="p-0 max-w-sm">
				<DialogHeader
					icon={<Icon icon={Lock} size={16} />}
					description={
						hasPassword
							? "Set a new password or remove it."
							: "Viewers need this password to watch."
					}
				>
					<DialogTitle>Password</DialogTitle>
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
								size="sm"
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
							size="sm"
							variant="gray"
							onClick={onClose}
							disabled={pending}
						>
							Cancel
						</Button>
						<Button
							type="submit"
							size="sm"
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
