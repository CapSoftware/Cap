"use client";

import {
	Dialog,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	DialogTrigger,
	Form,
	FormControl,
	FormField,
	Select,
} from "@cap/ui";
import { type Space, User } from "@cap/web-domain";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircle, Plus, Users, X } from "lucide-react";
import { useRouter } from "next/navigation";
import { useCallback, useEffect, useState } from "react";
import { useForm } from "react-hook-form";
import { toast } from "sonner";
import * as z from "zod";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import {
	normalizeSpaceRole,
	type SpaceRole,
	spaceRoleLabel,
} from "@/lib/permissions/roles";
import { useDashboardContext } from "../../../Contexts";
import { setSpaceMembers } from "../actions";
import type { SpaceMemberData } from "../page";
import { MemberSelect } from "./MemberSelect";

type MembersIndicatorProps = {
	memberCount: number;
	members: SpaceMemberData[];
	organizationMembers: SpaceMemberData[];
	spaceId: Space.SpaceIdOrOrganisationId;
	canManageMembers: boolean;
	onAddVideos?: () => void;
};

export const MembersIndicator = ({
	memberCount,
	members,
	organizationMembers,
	spaceId,
	canManageMembers,
	onAddVideos,
}: MembersIndicatorProps) => {
	const { user } = useDashboardContext();
	const router = useRouter();
	const [open, setOpen] = useState(false);
	const [isLoading, setIsLoading] = useState(false);
	const [memberRoles, setMemberRoles] = useState<Record<string, SpaceRole>>({});
	const roleOptions = [
		{ value: "member", label: "Member" },
		{ value: "admin", label: "Admin" },
	];

	const formSchema = z.object({
		members: z.array(z.string()).optional(),
	});

	const form = useForm<z.infer<typeof formSchema>>({
		resolver: zodResolver(formSchema),
		defaultValues: {
			members: members.map((m) => m.userId),
		},
	});

	const resetToSaved = useCallback(() => {
		setMemberRoles(
			Object.fromEntries(
				members.map((member) => [
					member.userId,
					normalizeSpaceRole(member.role) ?? "member",
				]),
			),
		);
		form.reset({
			members: members.map((member) => member.userId),
		});
	}, [members, form]);

	useEffect(() => {
		resetToSaved();
	}, [resetToSaved]);

	// Edits that were closed without saving must not come back on reopen.
	const handleOpenChange = (next: boolean) => {
		if (next) resetToSaved();
		setOpen(next);
	};

	const handleSaveMembers = async (selectedUserIds: User.UserId[]) => {
		if (!canManageMembers) return;

		const currentIds = members.map((m) => m.userId).sort();
		const selectedIds = (selectedUserIds ?? []).slice().sort();
		const noChange =
			currentIds.length === selectedIds.length &&
			currentIds.every((id, i) => id === selectedIds[i]) &&
			currentIds.every(
				(id) =>
					(normalizeSpaceRole(members.find((m) => m.userId === id)?.role) ??
						"member") === (memberRoles[id] ?? "member"),
			);

		if (noChange) {
			toast.info("Nothing changed");
			return;
		}

		setIsLoading(true);
		try {
			await setSpaceMembers({
				spaceId,
				userIds: selectedUserIds ?? [],
				members: (selectedUserIds ?? []).map((userId) => ({
					userId,
					role: memberRoles[userId] ?? "member",
				})),
				role: "member",
			});
			toast.success("Members saved");
			setOpen(false);
			router.refresh();
		} catch (error) {
			console.error("Failed to update members:", error);
			toast.error("Couldn't save members");
		} finally {
			setIsLoading(false);
		}
	};

	const OrgMembers = useCallback(
		(field: { value?: string[] }) => {
			return organizationMembers
				.filter((m) => (field.value ?? []).includes(m.userId))
				.map((m) => ({
					value: m.userId,
					label: m.name || m.email,
					image: m.image || undefined,
				}));
		},
		[organizationMembers],
	);

	// You first, then admins, then everyone else by name.
	const byYouThenRole = <T,>(
		list: T[],
		id: (item: T) => string,
		role: (item: T) => SpaceRole,
		name: (item: T) => string,
	) =>
		list.slice().sort((a, b) => {
			const youA = id(a) === user.id ? 0 : 1;
			const youB = id(b) === user.id ? 0 : 1;
			if (youA !== youB) return youA - youB;
			const roleA = role(a) === "admin" ? 0 : 1;
			const roleB = role(b) === "admin" ? 0 : 1;
			if (roleA !== roleB) return roleA - roleB;
			return name(a).localeCompare(name(b));
		});

	const previewMembers = members.slice(0, 3);

	return (
		<div className="flex gap-2 items-center">
			<Dialog open={open} onOpenChange={handleOpenChange}>
				<DialogTrigger asChild>
					<AppButton
						variant="secondary"
						className="z-10 h-10 shrink-0 tabular-nums sm:h-9 sm:[@media(pointer:coarse)]:h-10"
					>
						{previewMembers.length > 0 ? (
							<span
								aria-hidden
								className="flex items-center -space-x-1.5 mr-0.5"
							>
								{previewMembers.map((member) => (
									<SignedImageUrl
										key={member.id}
										image={member.image}
										name={member.name || member.email}
										className="size-5 rounded-full ring-2 ring-app-surface"
										letterClass="text-[10px]"
									/>
								))}
							</span>
						) : (
							<Icon icon={Users} size={16} className="text-fg-3" />
						)}
						{memberCount} {memberCount === 1 ? "member" : "members"}
					</AppButton>
				</DialogTrigger>
				<DialogContent className="max-w-md">
					<DialogHeader
						description={
							canManageMembers
								? "Add people and choose who can manage this space."
								: "Everyone who can see this space."
						}
					>
						<DialogTitle>
							Members{" "}
							<span className="font-normal tabular-nums text-fg-2">
								{memberCount}
							</span>
						</DialogTitle>
					</DialogHeader>

					<div className="p-5">
						<div className="flex flex-col">
							{canManageMembers ? (
								<Form {...form}>
									<FormField
										control={form.control}
										name="members"
										render={({ field }) => {
											const selectedMembers = byYouThenRole(
												OrgMembers(field),
												(m) => m.value,
												(m) => memberRoles[m.value] ?? "member",
												(m) => m.label,
											);
											return (
												<FormControl>
													<div className="flex flex-col gap-3">
														<MemberSelect
															placeholder="Add a member…"
															disabled={false}
															canManageMembers={true}
															showEmptyIfNoMembers={false}
															hideSelected
															selected={selectedMembers}
															onSelect={(selected) => {
																const selectedIds = selected.map(
																	(opt) => opt.value,
																);
																field.onChange(selectedIds);
																setMemberRoles((prev) => {
																	const next: Record<string, SpaceRole> = {};
																	for (const userId of selectedIds) {
																		next[userId] = prev[userId] ?? "member";
																	}
																	return next;
																});
															}}
														/>
														{selectedMembers.length > 0 && (
															<ul className="overflow-y-auto -mx-2.5 max-h-[min(60vh,480px)]">
																{selectedMembers.map((member) => {
																	const isYou = member.value === user.id;
																	return (
																		<li
																			key={member.value}
																			className="flex gap-3 items-center px-2.5 py-1 min-h-10"
																		>
																			<SignedImageUrl
																				name={member.label}
																				image={member.image}
																				className="size-7"
																				letterClass="text-micro"
																			/>
																			<span className="flex-1 min-w-0 truncate text-ui text-fg-1">
																				{member.label}
																				{isYou && (
																					<span className="text-fg-2">
																						{" "}
																						(you)
																					</span>
																				)}
																			</span>
																			<Select
																				value={
																					memberRoles[member.value] ?? "member"
																				}
																				placeholder="Role"
																				options={roleOptions}
																				size="sm"
																				aria-label={`Role for ${member.label}`}
																				disabled={isYou}
																				onValueChange={(value) => {
																					setMemberRoles((prev) => ({
																						...prev,
																						[member.value]:
																							normalizeSpaceRole(value) ??
																							"member",
																					}));
																				}}
																			/>
																			{isYou ? (
																				<span
																					aria-hidden
																					className="shrink-0 size-7"
																				/>
																			) : (
																				<AppButton
																					variant="ghost"
																					size="sm"
																					square
																					aria-label={`Remove ${member.label}`}
																					onClick={() =>
																						field.onChange(
																							(field.value ?? []).filter(
																								(id) => id !== member.value,
																							),
																						)
																					}
																				>
																					<Icon icon={X} size={14} />
																				</AppButton>
																			)}
																		</li>
																	);
																})}
															</ul>
														)}
													</div>
												</FormControl>
											);
										}}
									/>
								</Form>
							) : (
								<ul className="overflow-y-auto -mx-2.5 max-h-[min(60vh,480px)]">
									{byYouThenRole(
										members,
										(m) => m.userId,
										(m) => normalizeSpaceRole(m.role) ?? "member",
										(m) => m.name || m.email,
									).map((member) => (
										<li
											key={member.userId}
											className="flex gap-3 items-center px-2.5 h-10"
										>
											<SignedImageUrl
												name={member.name || member.email}
												image={member.image || undefined}
												className="size-7"
												letterClass="text-micro"
											/>
											<span className="flex-1 min-w-0 truncate text-ui text-fg-1">
												{member.name || member.email}
												{member.userId === user.id && (
													<span className="text-fg-2"> (you)</span>
												)}
											</span>
											<span className="shrink-0 text-caption text-fg-2">
												{spaceRoleLabel(
													normalizeSpaceRole(member.role) ?? "member",
												)}
											</span>
										</li>
									))}
								</ul>
							)}
						</div>
					</div>

					<DialogFooter>
						<AppButton
							variant="secondary"
							className="[@media(pointer:coarse)]:h-10"
							onClick={() => setOpen(false)}
						>
							Close
						</AppButton>
						{canManageMembers && (
							<AppButton
								onClick={() =>
									handleSaveMembers(
										form
											.getValues("members")
											?.map((v) => User.UserId.make(v)) ?? [],
									)
								}
								disabled={isLoading}
								variant="primary"
								className="[@media(pointer:coarse)]:h-10"
							>
								{isLoading && (
									<Icon
										icon={LoaderCircle}
										size={16}
										className="motion-safe:animate-spin"
									/>
								)}
								Save
							</AppButton>
						)}
					</DialogFooter>
				</DialogContent>
			</Dialog>

			{onAddVideos && (
				<AppButton
					variant="primary"
					className="h-10 shrink-0 sm:h-9 sm:[@media(pointer:coarse)]:h-10"
					onClick={onAddVideos}
				>
					<Icon icon={Plus} size={16} />
					Add videos
				</AppButton>
			)}
		</div>
	);
};
