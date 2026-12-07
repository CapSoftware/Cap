"use client";

import {
	Button,
	Dialog,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "@cap/ui";
import { useMutation } from "@tanstack/react-query";
import { LogOut } from "lucide-react";
import { signOut } from "next-auth/react";
import { useState } from "react";
import { toast } from "sonner";
import { resetUser } from "@/app/utils/analytics";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import {
	SettingsCard,
	SettingsRow,
	SettingsSection,
} from "../../organization/_components/settings-ui";
import { signOutAllDevices } from "../server";

export function SignOutEverywhere() {
	const [open, setOpen] = useState(false);

	const mutation = useMutation({
		mutationFn: signOutAllDevices,
		onSuccess: () => {
			toast.success("Signed out everywhere");
			setOpen(false);
			resetUser();
			signOut({ callbackUrl: "/login" });
		},
		onError: () => {
			toast.error("Couldn't sign out everywhere. Try again.");
		},
	});

	return (
		<>
			<SettingsSection title="Sessions">
				<SettingsCard>
					<SettingsRow
						title="Sign out everywhere"
						description="Signs out every browser, desktop app and CLI key, and removes your passkeys."
						control={
							<AppButton
								variant="secondary"
								className="text-app-danger-text border-app-danger-line hover:bg-app-danger-soft [@media(pointer:coarse)]:h-10"
								onClick={() => setOpen(true)}
							>
								<Icon icon={LogOut} size={14} />
								Sign out everywhere
							</AppButton>
						}
					/>
				</SettingsCard>
			</SettingsSection>
			<Dialog
				open={open}
				onOpenChange={(next) => {
					if (!mutation.isPending) setOpen(next);
				}}
			>
				<DialogContent>
					<DialogHeader
						icon={<Icon icon={LogOut} />}
						description="Every session, desktop sign-in and CLI API key stops working, and your passkeys are removed. You'll be signed out here too."
					>
						<DialogTitle>Sign out everywhere?</DialogTitle>
					</DialogHeader>
					<DialogFooter>
						<Button
							type="button"
							variant="gray"
							disabled={mutation.isPending}
							onClick={() => setOpen(false)}
						>
							Cancel
						</Button>
						<Button
							type="button"
							variant="destructive"
							onClick={() => mutation.mutate()}
							spinner={mutation.isPending}
							spinnerColor="currentColor"
							spinnerBorderColor="rgba(128,128,128,0.25)"
							disabled={mutation.isPending}
						>
							{mutation.isPending ? "Signing out…" : "Sign out everywhere"}
						</Button>
					</DialogFooter>
				</DialogContent>
			</Dialog>
		</>
	);
}
