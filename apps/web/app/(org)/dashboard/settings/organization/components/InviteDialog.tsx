"use client";

import {
	Button,
	Dialog,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	Input,
	SelectContent,
	SelectItem,
	SelectRoot,
	SelectTrigger,
	SelectValue,
	Switch,
} from "@cap/ui";
import { useMutation } from "@tanstack/react-query";
import { X } from "lucide-react";
import { useRouter } from "next/navigation";
import { useEffect, useId, useState } from "react";
import { toast } from "sonner";
import { sendOrganizationInvites } from "@/actions/organization/send-invites";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { getClientErrorMessage } from "@/lib/client-error-message";
import { useDashboardContext } from "../../../Contexts";

interface InviteDialogProps {
	isOpen: boolean;
	setIsOpen: (open: boolean) => void;
}

type InviteRole = "admin" | "member";
type InviteEmail = {
	email: string;
	role: InviteRole;
};

const roleOptions = [
	{ value: "member", label: "Member" },
	{ value: "admin", label: "Admin" },
];

export const InviteDialog = ({ isOpen, setIsOpen }: InviteDialogProps) => {
	const router = useRouter();
	const { activeOrganization } = useDashboardContext();
	const [inviteEmails, setInviteEmails] = useState<InviteEmail[]>([]);
	const [emailInput, setEmailInput] = useState("");
	const [sendEmailNotifications, setSendEmailNotifications] = useState(true);
	const [invalidEmails, setInvalidEmails] = useState<string[]>([]);
	const emailInputId = useId();
	const emailHintId = useId();
	const emailErrorId = useId();
	const sendEmailLabelId = useId();
	const sendEmailHintId = useId();
	const sendEmailSwitchId = useId();
	const emailRegex = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;

	useEffect(() => {
		if (!isOpen) {
			setInviteEmails([]);
			setEmailInput("");
			setSendEmailNotifications(true);
			setInvalidEmails([]);
		}
	}, [isOpen]);

	const buildInviteEmailsWithPendingInput = () => {
		const newEmails = emailInput
			.split(",")
			.map((email) => email.trim().toLowerCase())
			.filter((email) => email !== "");

		const invalid = newEmails.filter((email) => !emailRegex.test(email));
		setInvalidEmails(invalid);
		if (invalid.length > 0) return null;

		const validEmails = newEmails.filter((email) => emailRegex.test(email));
		const inviteMap = new Map(
			inviteEmails.map((invite) => [invite.email, invite]),
		);

		for (const email of validEmails) {
			if (!inviteMap.has(email)) {
				inviteMap.set(email, { email, role: "member" });
			}
		}

		return Array.from(inviteMap.values());
	};

	const handleAddEmails = () => {
		const nextInviteEmails = buildInviteEmailsWithPendingInput();
		if (!nextInviteEmails) return;

		setInviteEmails(nextInviteEmails);
		setEmailInput("");
	};

	const handleRemoveEmail = (email: string) => {
		setInviteEmails(inviteEmails.filter((invite) => invite.email !== email));
	};

	const handleUpdateEmailRole = (email: string, role: InviteRole) => {
		setInviteEmails(
			inviteEmails.map((invite) =>
				invite.email === email ? { ...invite, role } : invite,
			),
		);
	};

	const sendInvites = useMutation({
		mutationFn: async (emails: InviteEmail[]) => {
			if (!activeOrganization?.organization.id) {
				throw new Error("No active organization");
			}
			return await sendOrganizationInvites(
				emails,
				activeOrganization.organization.id,
				"member",
				{ sendEmailNotifications },
			);
		},
		onSuccess: (result) => {
			if (result.skippedEmails.length > 0) {
				toast.warning(
					`Invites created but not emailed because email is not configured. Share the invite links with: ${result.skippedEmails.join(", ")}`,
				);
			}
			if (result.failedEmails.length > 0) {
				toast.warning(
					sendEmailNotifications
						? `Invite email delivery failed for: ${result.failedEmails.join(", ")}`
						: `Could not add: ${result.failedEmails.join(", ")}`,
				);
			}
			if (result.pendingEmails.length > 0) {
				const pendingList = result.pendingEmails.join(", ");
				toast.success(
					result.addedEmails.length > 0
						? `${result.addedEmails.length} added. ${pendingList} join after they sign in and accept the invite.`
						: `${pendingList} join after they sign in and accept the invite.`,
				);
			} else if (
				result.failedEmails.length === 0 &&
				result.skippedEmails.length === 0
			) {
				toast.success(
					sendEmailNotifications
						? "Invites sent successfully"
						: result.addedEmails.length > 0
							? "Users added successfully"
							: "Everyone is already a member",
				);
			}
			setIsOpen(false);
			router.refresh();
		},
		onError: (error) => {
			console.error("Error sending invites:", error);
			toast.error(
				getClientErrorMessage(
					error,
					"We couldn't send the invites. Check your members list before trying again.",
				),
			);
		},
	});

	const handleSendInvites = () => {
		const nextInviteEmails = buildInviteEmailsWithPendingInput();
		if (!nextInviteEmails || nextInviteEmails.length === 0) return;

		setInviteEmails(nextInviteEmails);
		setEmailInput("");
		sendInvites.mutate(nextInviteEmails);
	};

	const hasPendingEmailInput = emailInput.trim() !== "";

	return (
		<Dialog open={isOpen} onOpenChange={setIsOpen}>
			<DialogContent
				aria-describedby={undefined}
				className="flex flex-col max-w-md"
			>
				<DialogHeader className="shrink-0">
					<DialogTitle className="[overflow-wrap:anywhere]">
						Invite to {activeOrganization?.organization.name}
					</DialogTitle>
				</DialogHeader>
				<div className="flex overflow-y-auto flex-col p-5 min-h-0">
					<section className="shrink-0">
						<label
							htmlFor={emailInputId}
							className="block mb-1.5 font-medium text-ui text-fg-1"
						>
							Email addresses
						</label>
						<Input
							id={emailInputId}
							value={emailInput}
							aria-invalid={invalidEmails.length > 0 || undefined}
							aria-describedby={
								invalidEmails.length > 0
									? `${emailErrorId} ${emailHintId}`
									: emailHintId
							}
							onChange={(e) => {
								setEmailInput(e.target.value);
								if (invalidEmails.length > 0) setInvalidEmails([]);
							}}
							placeholder="name@company.com"
							onBlur={(e) => {
								const relatedTarget = e.relatedTarget;
								if (
									relatedTarget instanceof HTMLElement &&
									relatedTarget.dataset.inviteSubmit === "true"
								) {
									return;
								}
								handleAddEmails();
							}}
							onKeyDown={(e) => {
								if (e.key === "Enter" || e.key === ",") {
									e.preventDefault();
									handleAddEmails();
								}
							}}
						/>
						{invalidEmails.length > 0 && (
							<p
								id={emailErrorId}
								role="alert"
								className="mt-1.5 text-caption text-app-danger-text [overflow-wrap:anywhere]"
							>
								Check {invalidEmails.join(", ")}
							</p>
						)}
						<p id={emailHintId} className="mt-1.5 text-caption text-fg-2">
							Separate with commas or press Enter.
						</p>
					</section>
					{inviteEmails.length > 0 && (
						<ul
							aria-label="People to invite"
							className="overflow-y-auto mt-3 -mx-2.5 min-h-12 max-h-60 [@media(max-height:32rem)]:max-h-none [@media(max-height:32rem)]:shrink-0"
						>
							{inviteEmails.map((invite) => (
								<li
									key={invite.email}
									className="grid grid-cols-[minmax(0,1fr)_112px_32px] gap-2 items-center py-1 pr-1 pl-2.5 min-h-11 rounded-lg transition-colors duration-150 hover:bg-app-hover"
								>
									<span className="text-ui text-fg-1 [overflow-wrap:anywhere]">
										{invite.email}
									</span>
									<SelectRoot
										value={invite.role}
										onValueChange={(value) =>
											handleUpdateEmailRole(
												invite.email,
												value === "admin" ? "admin" : "member",
											)
										}
									>
										<SelectTrigger
											aria-label={`Role for ${invite.email}`}
											className="w-[112px]"
										>
											<SelectValue placeholder="Role" />
										</SelectTrigger>
										<SelectContent>
											{roleOptions.map((option) => (
												<SelectItem key={option.value} value={option.value}>
													{option.label}
												</SelectItem>
											))}
										</SelectContent>
									</SelectRoot>
									<button
										type="button"
										aria-label={`Remove ${invite.email}`}
										onClick={() => handleRemoveEmail(invite.email)}
										className="flex justify-center items-center rounded-md transition-colors duration-150 ease-snap size-8 text-fg-3 hover:bg-app-hover hover:text-fg-1 focus-ring hit"
									>
										<Icon icon={X} size={14} />
									</button>
								</li>
							))}
						</ul>
					)}
					<section className="pt-5 mt-5 border-t border-app-line shrink-0">
						<label
							htmlFor={sendEmailSwitchId}
							className="flex gap-3 justify-between items-center cursor-pointer"
						>
							<span className="flex flex-col min-w-0">
								<span
									id={sendEmailLabelId}
									className="font-medium text-ui text-fg-1"
								>
									Send invite email
								</span>
								<span id={sendEmailHintId} className="text-caption text-fg-2">
									Turn off to add people on your domain without emailing them
								</span>
							</span>
							<Switch
								id={sendEmailSwitchId}
								aria-label="Send invite email"
								aria-labelledby={sendEmailLabelId}
								aria-describedby={sendEmailHintId}
								checked={sendEmailNotifications}
								onCheckedChange={setSendEmailNotifications}
							/>
						</label>
					</section>
				</div>
				<DialogFooter className="shrink-0">
					<AppButton
						type="button"
						variant="secondary"
						className="[@media(pointer:coarse)]:h-10"
						onClick={() => setIsOpen(false)}
					>
						Cancel
					</AppButton>
					<Button
						type="button"
						size="sm"
						variant="primary"
						spinner={sendInvites.isPending}
						spinnerColor="currentColor"
						spinnerBorderColor="rgba(128,128,128,0.25)"
						disabled={
							sendInvites.isPending ||
							(inviteEmails.length === 0 && !hasPendingEmailInput)
						}
						data-invite-submit="true"
						onClick={handleSendInvites}
					>
						{sendEmailNotifications ? "Send invites" : "Add people"}
					</Button>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
};
