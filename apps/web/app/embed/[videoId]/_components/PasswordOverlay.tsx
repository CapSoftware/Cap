"use client";

import { Button, Dialog, DialogContent, Input, Logo } from "@cap/ui";
import type { Video } from "@cap/web-domain";
import { useMutation } from "@tanstack/react-query";
import { useRouter } from "next/navigation";
import { useId, useState } from "react";
import { toast } from "sonner";
import { verifyVideoPassword } from "@/actions/videos/password";
import { getClientErrorMessage } from "@/lib/client-error-message";

interface PasswordOverlayProps {
	isOpen: boolean;
	videoId: Video.VideoId;
}

export const PasswordOverlay: React.FC<PasswordOverlayProps> = ({
	isOpen,
	videoId,
}) => {
	const [password, setPassword] = useState("");
	const router = useRouter();
	const passwordId = useId();

	const verifyPassword = useMutation({
		mutationFn: () =>
			verifyVideoPassword(videoId, password).then((v) => {
				if (v.success) return v.value;
				throw new Error(v.error);
			}),
		onSuccess: (result) => {
			toast.success(result);
			router.refresh();
		},
		onError: (e) => {
			toast.error(
				getClientErrorMessage(e, "Could not verify the video password."),
			);
		},
	});

	const canSubmit = !verifyPassword.isPending && Boolean(password.trim());

	return (
		<Dialog open={isOpen}>
			<DialogContent className="w-[95vw] max-w-sm p-4 sm:p-6 md:p-8 sm:max-w-md">
				<div className="flex flex-col items-center space-y-4 sm:space-y-6">
					<div className="flex flex-col items-center space-y-3 sm:space-y-4">
						<Logo className="w-16 sm:w-20 md:w-24 h-auto" />
						<div className="text-center space-y-2">
							<h2 className="text-lg sm:text-xl font-semibold text-gray-12">
								Protected Video
							</h2>
							<p className="text-xs sm:text-sm text-gray-10 max-w-xs sm:max-w-sm px-2 sm:px-0">
								This video is password protected. Please enter the password to
								continue watching.
							</p>
						</div>
					</div>

					<div className="w-full space-y-3 sm:space-y-4">
						<div className="space-y-2">
							<label
								htmlFor={passwordId}
								className="text-sm font-medium text-gray-12"
							>
								Password
							</label>
							<Input
								id={passwordId}
								type="password"
								value={password}
								onChange={(e) => setPassword(e.target.value)}
								// An iframe sandboxed without `allow-forms` can't submit a form.
								onKeyDown={(e) => {
									if (e.repeat || e.nativeEvent.isComposing) return;
									if (e.key === "Enter" && canSubmit) verifyPassword.mutate();
								}}
								placeholder="Enter password"
								className="w-full"
								autoFocus
							/>
						</div>
						<Button
							type="button"
							variant="dark"
							size="lg"
							className="w-full"
							spinner={verifyPassword.isPending}
							disabled={!canSubmit}
							onClick={() => verifyPassword.mutate()}
						>
							{verifyPassword.isPending ? "Verifying..." : "Access Video"}
						</Button>
					</div>
				</div>
			</DialogContent>
		</Dialog>
	);
};
