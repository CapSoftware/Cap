"use client";

import { buildEnv } from "@cap/env";
import {
	Avatar,
	SelectContent,
	SelectItem,
	SelectRoot,
	SelectTrigger,
	SelectValue,
	Switch,
} from "@cap/ui";
import { useMutation } from "@tanstack/react-query";
import { format } from "date-fns";
import { Mail, MailX, Search, UserMinus, X } from "lucide-react";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { toast } from "sonner";
import { removeOrganizationInvite } from "@/actions/organization/remove-invite";
import { removeOrganizationMember } from "@/actions/organization/remove-member";
import { toggleProSeat } from "@/actions/organization/toggle-pro-seat";
import { updateOrganizationMemberRole } from "@/actions/organization/update-member-role";
import { ConfirmationDialog } from "@/app/(org)/dashboard/_components/ConfirmationDialog";
import { useDashboardContext } from "@/app/(org)/dashboard/Contexts";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { getClientErrorMessage } from "@/lib/client-error-message";
import {
	type AssignableOrganizationRole,
	canChangeOrganizationMemberRole,
	canManageOrganizationBilling,
	canManageOrganizationMembers,
	canManageOrganizationProSeats,
	canRemoveOrganizationMember,
	getEffectiveOrganizationRole,
	normalizeAssignableOrganizationRole,
	organizationRoleLabel,
} from "@/lib/permissions/roles";
import { calculateSeats } from "@/utils/organization";
import {
	doodleHost,
	PaperPlaneDoodle,
	SeatMeter,
} from "../_components/doodles";
import {
	SettingsCard,
	SettingsNotice,
	SettingsSection,
	StatusChip,
} from "../_components/settings-ui";
import { SeatManagementCard } from "./SeatManagementCard";

interface MembersCardProps {
	setIsInviteDialogOpen: (isOpen: boolean) => void;
}

const SEARCH_THRESHOLD = 8;

const roleOptions = [
	{ value: "admin", label: "Admin" },
	{ value: "member", label: "Member" },
];

const plural = (count: number, word: string) =>
	`${count} ${word}${count === 1 ? "" : "s"}`;

const BILLING_HREF = "/dashboard/settings/organization/billing";

const memberDisplayName = (member: {
	user: { name: string | null; lastName: string | null; email: string };
}) =>
	[member.user.name, member.user.lastName].filter(Boolean).join(" ") ||
	member.user.email;

const timeOf = (value: Date | string) => new Date(value).getTime();

export const MembersCard = ({ setIsInviteDialogOpen }: MembersCardProps) => {
	const router = useRouter();
	const { activeOrganization, user } = useDashboardContext();
	const { proSeatsRemaining, proSeatsUsed, proSeatsTotal } = calculateSeats({
		...(activeOrganization || {}),
		ownerId: activeOrganization?.organization.ownerId,
		ownerIsPro: Boolean(activeOrganization?.ownerIsPro),
	});
	const currentMember = activeOrganization?.members.find(
		(member) => member.userId === user.id,
	);
	const currentRole = getEffectiveOrganizationRole({
		userId: user.id,
		ownerId: activeOrganization?.organization.ownerId,
		memberRole: currentMember?.role,
	});
	const pendingInviteEmails = new Set(
		activeOrganization?.invites?.map((invite) =>
			invite.invitedEmail.toLowerCase(),
		) ?? [],
	);
	const memberEmails = new Set(
		activeOrganization?.members?.map((member) =>
			member.user.email.toLowerCase(),
		) ?? [],
	);
	const canManageMembers = canManageOrganizationMembers(currentRole);
	const canManageProSeats = canManageOrganizationProSeats(currentRole);
	const canManageBilling = canManageOrganizationBilling(currentRole);

	const [pendingMember, setPendingMember] = useState<{
		id: string;
		name: string;
		email: string;
	} | null>(null);
	const [pendingInvite, setPendingInvite] = useState<{
		id: string;
		email: string;
	} | null>(null);
	const [search, setSearch] = useState("");
	const organizationName = activeOrganization?.organization.name ?? "";
	const showMemberManagerToast = () => {
		toast.error("Only admins and owners can manage organization members");
	};

	const deleteInviteMutation = useMutation({
		mutationFn: (inviteId: string) => {
			if (!activeOrganization?.organization.id) {
				throw new Error("Organization not found");
			}
			return removeOrganizationInvite(
				inviteId,
				activeOrganization.organization.id,
			);
		},
		onSuccess: () => {
			toast.success("Invite revoked");
			setPendingInvite(null);
			router.refresh();
		},
		onError: () => {
			toast.error("Couldn't revoke the invite. Try again.");
		},
	});

	const removeMemberMutation = useMutation({
		mutationFn: (memberId: string) => {
			if (!activeOrganization?.organization.id) {
				throw new Error("Organization not found");
			}
			return removeOrganizationMember(
				memberId,
				activeOrganization.organization.id,
			);
		},
		onSuccess: () => {
			toast.success(
				pendingMember ? `${pendingMember.name} removed` : "Member removed",
			);
			setPendingMember(null);
			router.refresh();
		},
		onError: (error) => {
			toast.error(
				getClientErrorMessage(error, "Couldn't remove this member. Try again."),
			);
		},
	});

	const updateRoleMutation = useMutation({
		mutationFn: ({
			memberId,
			role,
		}: {
			memberId: string;
			role: AssignableOrganizationRole;
		}) => {
			if (!activeOrganization?.organization.id) {
				throw new Error("Organization not found");
			}
			return updateOrganizationMemberRole(
				memberId,
				activeOrganization.organization.id,
				role,
			);
		},
		onSuccess: () => {
			toast.success("Role updated");
			router.refresh();
		},
		onError: (error) => {
			toast.error(getClientErrorMessage(error, "Failed to update role"));
		},
	});

	const toggleProSeatMutation = useMutation({
		mutationFn: ({
			memberId,
			enable,
		}: {
			memberId: string;
			enable: boolean;
		}) => {
			if (!activeOrganization?.organization.id) {
				throw new Error("Organization not found");
			}
			return toggleProSeat(
				memberId,
				activeOrganization.organization.id,
				enable,
			);
		},
		onSuccess: (_data, { enable }) => {
			toast.success(enable ? "Pro seat assigned" : "Pro seat removed");
			router.refresh();
		},
		onError: (error) => {
			toast.error(getClientErrorMessage(error, "Failed to update Pro seat"));
		},
	});

	const openInvite = () => {
		if (!canManageMembers) {
			showMemberManagerToast();
			return;
		}
		setIsInviteDialogOpen(true);
	};

	const ownerId = activeOrganization?.organization.ownerId;
	const unsortedMembers = activeOrganization?.members ?? [];
	const roleRank = (member: (typeof unsortedMembers)[number]) => {
		if (member.user.id === ownerId) return 0;
		if (member.user.id === user.id) return 1;
		return getEffectiveOrganizationRole({
			userId: member.user.id,
			ownerId,
			memberRole: member.role,
		}) === "admin"
			? 2
			: 3;
	};
	const members = [...unsortedMembers].sort(
		(a, b) =>
			roleRank(a) - roleRank(b) ||
			memberDisplayName(a).localeCompare(memberDisplayName(b), undefined, {
				sensitivity: "base",
			}),
	);
	const invites = (activeOrganization?.invites ?? [])
		.filter((invite) => !memberEmails.has(invite.invitedEmail.toLowerCase()))
		.sort((a, b) => timeOf(b.createdAt) - timeOf(a.createdAt));
	const hasActiveProvider = Boolean(
		activeOrganization?.hasActiveProSeatProvider,
	);
	const anyMemberHasSeat = unsortedMembers.some((member) => member.hasProSeat);
	const seatsPaused = !hasActiveProvider && anyMemberHasSeat;
	const noSeats = proSeatsTotal === 0 && !anyMemberHasSeat;
	const query = search.trim().toLowerCase();
	const showSearch =
		query.length > 0 || members.length + invites.length >= SEARCH_THRESHOLD;
	const visibleMembers = query
		? members.filter((member) =>
				`${member.user.name ?? ""} ${member.user.lastName ?? ""} ${member.user.email}`
					.toLowerCase()
					.includes(query),
			)
		: members;
	const visibleInvites = query
		? invites.filter((invite) =>
				invite.invitedEmail.toLowerCase().includes(query),
			)
		: invites;
	const isAlone = members.length <= 1 && invites.length === 0;
	const noMatches =
		query.length > 0 && !visibleMembers.length && !visibleInvites.length;

	return (
		<>
			<ConfirmationDialog
				open={pendingMember !== null}
				icon={<Icon icon={UserMinus} />}
				title={
					pendingMember && pendingMember.name !== pendingMember.email
						? `Remove ${pendingMember.name}?`
						: "Remove member?"
				}
				description={
					<>
						<bdi className="block mb-2 font-medium text-fg-1">
							{pendingMember?.email}
						</bdi>
						They’ll lose access to {organizationName}. You can invite them again
						later.
					</>
				}
				confirmLabel={removeMemberMutation.isPending ? "Removing…" : "Remove"}
				confirmVariant="destructive"
				cancelLabel="Cancel"
				loading={removeMemberMutation.isPending}
				onConfirm={() => {
					if (pendingMember) {
						removeMemberMutation.mutate(pendingMember.id);
					}
				}}
				onCancel={() => {
					if (removeMemberMutation.isPending) return;
					setPendingMember(null);
				}}
			/>
			<ConfirmationDialog
				open={pendingInvite !== null}
				icon={<Icon icon={MailX} />}
				title="Revoke invite?"
				description={
					<>
						<bdi className="block mb-2 font-medium text-fg-1">
							{pendingInvite?.email}
						</bdi>
						The invite link will stop working. You can invite them again later.
					</>
				}
				confirmLabel={deleteInviteMutation.isPending ? "Revoking…" : "Revoke"}
				confirmVariant="destructive"
				cancelLabel="Cancel"
				loading={deleteInviteMutation.isPending}
				onConfirm={() => {
					if (pendingInvite) deleteInviteMutation.mutate(pendingInvite.id);
				}}
				onCancel={() => {
					if (deleteInviteMutation.isPending) return;
					setPendingInvite(null);
				}}
			/>
			<SettingsSection
				title="Members"
				action={
					<div className="flex gap-4 items-center">
						<span className="whitespace-nowrap text-ui text-fg-2">
							{plural(members.length, "member")}
							{invites.length > 0 && (
								<span className="hidden xs:inline">
									{` · ${invites.length} invited`}
								</span>
							)}
						</span>
						<AppButton
							type="button"
							variant="primary"
							className="[@media(pointer:coarse)]:h-10"
							onClick={openInvite}
							disabled={!canManageMembers}
						>
							Invite people
						</AppButton>
					</div>
				}
			>
				<SettingsCard>
					{!buildEnv.NEXT_PUBLIC_IS_CAP ? null : canManageBilling &&
						hasActiveProvider ? (
						<SeatManagementCard key={activeOrganization?.organization.id} />
					) : seatsPaused ? (
						<div className="px-4 py-3.5 sm:px-5">
							<SettingsNotice>
								{canManageBilling ? (
									<>
										Pro seats are paused. Renew in{" "}
										<Link
											href={BILLING_HREF}
											className="font-medium rounded-sm underline underline-offset-4 text-fg-1 focus-ring"
										>
											Billing
										</Link>{" "}
										to turn them back on.
									</>
								) : (
									"Pro seats are paused until the organization owner renews them."
								)}
							</SettingsNotice>
						</div>
					) : (
						<div className="flex flex-wrap gap-x-6 gap-y-3 justify-between items-center px-4 py-3.5 sm:px-5">
							{noSeats ? (
								<p className="text-ui text-fg-2">
									Give your team Pro seats to unlock unlimited sharing.
								</p>
							) : (
								<div className="flex flex-wrap gap-x-4 gap-y-2 items-center">
									<SeatMeter used={proSeatsUsed} total={proSeatsTotal} />
									<p className="text-ui text-fg-2">
										<span className="font-medium tabular-nums text-fg-1">
											{proSeatsUsed} of {proSeatsTotal}
										</span>{" "}
										Pro seats in use
									</p>
								</div>
							)}
							{canManageBilling ? (
								<Link
									href={BILLING_HREF}
									className="font-medium rounded-sm text-ui underline-offset-4 text-fg-1 hover:underline focus-ring"
								>
									{activeOrganization?.ownerIsPro
										? "Open Billing"
										: "Upgrade to Pro"}
								</Link>
							) : (
								<p className="text-ui text-fg-2">
									The organization owner manages seats.
								</p>
							)}
						</div>
					)}

					{showSearch && (
						<div className="flex gap-2 items-center pr-2 pl-4 h-11 transition-[background-color,box-shadow] duration-150 ease-snap focus-within:bg-app-hover focus-within:shadow-[inset_0_0_0_2px_var(--app-accent)] sm:pl-5">
							<label className="flex flex-1 gap-2.5 items-center self-stretch min-w-0">
								<Icon icon={Search} className="shrink-0 text-fg-3" />
								<span className="sr-only">Search members</span>
								<input
									type="search"
									value={search}
									onChange={(event) => setSearch(event.target.value)}
									onKeyDown={(event) => {
										if (event.key === "Escape" && search) {
											event.preventDefault();
											setSearch("");
										}
									}}
									placeholder="Search by name or email"
									className="flex-1 self-stretch min-w-0 text-[16px] bg-transparent outline-none md:text-ui text-fg-1 placeholder:text-fg-3 [&::-webkit-search-cancel-button]:appearance-none"
								/>
							</label>
							{search && (
								<button
									type="button"
									aria-label="Clear search"
									onClick={() => setSearch("")}
									className="flex justify-center items-center rounded-md transition-colors duration-150 size-8 shrink-0 text-fg-3 hover:bg-app-press hover:text-fg-1 focus-ring [@media(pointer:coarse)]:size-10"
								>
									<Icon icon={X} size={14} />
								</button>
							)}
						</div>
					)}

					{visibleMembers.map((member) => {
						const memberIsOwner =
							member.user.id === activeOrganization?.organization.ownerId;
						const memberRole = getEffectiveOrganizationRole({
							userId: member.user.id,
							ownerId: activeOrganization?.organization.ownerId,
							memberRole: member.role,
						});
						const assignableRole =
							normalizeAssignableOrganizationRole(memberRole);
						const canUpdateRole = canChangeOrganizationMemberRole({
							actorRole: currentRole,
							actorUserId: user.id,
							targetUserId: member.user.id,
							ownerId: activeOrganization?.organization.ownerId,
							targetRole: memberRole,
							nextRole: assignableRole,
						});
						const canRemoveMember = canRemoveOrganizationMember({
							actorRole: currentRole,
							actorUserId: user.id,
							targetUserId: member.user.id,
							ownerId: activeOrganization?.organization.ownerId,
							targetRole: memberRole,
						});
						const roleUpdating =
							updateRoleMutation.isPending &&
							updateRoleMutation.variables?.memberId === member.id;
						const seatUpdating =
							toggleProSeatMutation.isPending &&
							toggleProSeatMutation.variables?.memberId === member.id;
						const noSeatsLeft = !member.hasProSeat && proSeatsRemaining <= 0;
						const displayName = memberDisplayName(member);
						const isOwnerRole = memberIsOwner || memberRole === "owner";

						return (
							<div
								key={member.id}
								className="flex flex-wrap gap-x-4 gap-y-2.5 items-center px-4 py-3 sm:px-5"
							>
								<div className="flex flex-1 gap-3 items-center min-w-0 basis-56">
									<Avatar
										name={member.user.name ?? member.user.email}
										imageUrl={member.user.image}
										className="size-9 shrink-0"
										letterClass="text-sm"
									/>
									<div className="flex flex-col min-w-0">
										<div className="flex gap-2 items-center min-w-0">
											<span className="font-medium truncate text-body text-fg-1">
												{displayName}
											</span>
											{member.user.id === user.id && (
												<span className="text-caption text-fg-2">You</span>
											)}
											{pendingInviteEmails.has(
												member.user.email.toLowerCase(),
											) && <StatusChip>Pending</StatusChip>}
										</div>
										<span className="truncate text-ui text-fg-2">
											{member.user.email}
										</span>
									</div>
								</div>
								<span className="hidden w-32 text-ui text-fg-2 xl:block">
									Joined {format(member.createdAt, "MMM d, yyyy")}
								</span>
								<div className="flex gap-2 items-center w-full min-[375px]:gap-3 min-[375px]:pl-12 sm:gap-4 sm:pl-0 sm:w-auto">
									<div className="w-[112px] shrink-0">
										{isOwnerRole ? (
											<span className="flex items-center px-3 h-8 font-medium text-ui text-fg-1">
												Owner
											</span>
										) : (
											<SelectRoot
												value={assignableRole ?? "member"}
												onValueChange={(value) => {
													const nextRole =
														normalizeAssignableOrganizationRole(value);
													if (!nextRole) return;
													updateRoleMutation.mutate({
														memberId: member.id,
														role: nextRole,
													});
												}}
												disabled={!canUpdateRole || roleUpdating}
											>
												<SelectTrigger aria-label={`Role for ${displayName}`}>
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
										)}
									</div>
									{buildEnv.NEXT_PUBLIC_IS_CAP && (
										<div className="flex gap-2 items-center sm:w-[124px]">
											{memberIsOwner ? (
												<span className="text-ui text-fg-2">
													{activeOrganization?.ownerIsPro
														? "Pro included"
														: "Free"}
												</span>
											) : member.hasProSeat && !hasActiveProvider ? (
												<StatusChip tone="warning">Paused</StatusChip>
											) : (
												<>
													<Switch
														aria-label={`Pro seat for ${displayName}`}
														title={
															noSeatsLeft
																? canManageBilling
																	? "No Pro seats left. Add seats above."
																	: "No Pro seats left. Ask the organization owner to add seats."
																: undefined
														}
														checked={member.hasProSeat}
														onCheckedChange={(checked) =>
															toggleProSeatMutation.mutate({
																memberId: member.id,
																enable: checked,
															})
														}
														disabled={
															!canManageProSeats || seatUpdating || noSeatsLeft
														}
													/>
													<span aria-hidden className="text-ui text-fg-2">
														{member.hasProSeat ? "Pro" : "Free"}
													</span>
												</>
											)}
										</div>
									)}
									<div className="flex justify-end ml-auto w-8 shrink-0 sm:ml-0 [@media(pointer:coarse)]:w-10">
										{!memberIsOwner && (
											<button
												type="button"
												aria-label={`Remove ${displayName}`}
												title="Remove from organization"
												className="flex justify-center items-center rounded-md transition-colors duration-150 hit size-8 [@media(pointer:coarse)]:size-10 text-fg-3 hover:bg-app-danger-soft hover:text-app-danger-text focus-ring disabled:opacity-40 disabled:cursor-not-allowed disabled:hover:bg-transparent disabled:hover:text-fg-3"
												onClick={() => {
													if (!canRemoveMember) {
														showMemberManagerToast();
														return;
													}
													setPendingMember({
														id: member.id,
														name: displayName,
														email: member.user.email,
													});
												}}
												disabled={!canRemoveMember}
											>
												<Icon icon={UserMinus} />
											</button>
										)}
									</div>
								</div>
							</div>
						);
					})}

					{visibleInvites.map((invite) => (
						<div
							key={invite.id}
							className="flex flex-wrap gap-x-4 gap-y-2.5 items-center px-4 py-3 sm:px-5"
						>
							<div className="flex flex-1 gap-3 items-center min-w-0 basis-56">
								<div className="flex justify-center items-center rounded-full border border-dashed size-9 shrink-0 border-app-line-strong text-fg-3">
									<Icon icon={Mail} />
								</div>
								<div className="flex flex-col min-w-0">
									<span className="font-medium text-body text-fg-1 [overflow-wrap:anywhere]">
										{invite.invitedEmail}
									</span>
									<span className="text-ui text-fg-2">
										Invited as{" "}
										{organizationRoleLabel(
											normalizeAssignableOrganizationRole(invite.role) ??
												"member",
										).toLowerCase()}
									</span>
								</div>
							</div>
							<div className="pl-12 sm:pl-0">
								<AppButton
									type="button"
									variant="secondary"
									className="[@media(pointer:coarse)]:h-10"
									aria-label={`Revoke invite for ${invite.invitedEmail}`}
									onClick={() => {
										if (canManageMembers) {
											setPendingInvite({
												id: invite.id,
												email: invite.invitedEmail,
											});
										} else {
											showMemberManagerToast();
										}
									}}
									disabled={!canManageMembers}
								>
									Revoke invite
								</AppButton>
							</div>
						</div>
					))}

					{noMatches && (
						<p className="px-4 py-8 text-center text-ui text-fg-2 sm:px-5">
							No one matches "{search.trim()}".
						</p>
					)}

					{isAlone && (
						<div
							className={`flex flex-col gap-4 items-center px-4 py-10 text-center sm:px-5 ${doodleHost}`}
						>
							<PaperPlaneDoodle />
							<div className="flex flex-col gap-1">
								<p className="font-medium text-body text-fg-1">
									It's just you in here
								</p>
								<p className="max-w-sm text-ui text-fg-2">
									Invite your team to share caps, comment and work in the same
									spaces.
								</p>
							</div>
							<AppButton
								type="button"
								variant="secondary"
								className="[@media(pointer:coarse)]:h-10"
								onClick={openInvite}
								disabled={!canManageMembers}
							>
								Invite people
							</AppButton>
						</div>
					)}
				</SettingsCard>
				<p aria-live="polite" className="sr-only">
					{noMatches ? `No one matches "${search.trim()}".` : ""}
				</p>
			</SettingsSection>
		</>
	);
};
