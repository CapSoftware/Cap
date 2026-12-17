"use client";

import {
	Dialog,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	DialogTrigger,
} from "@cap/ui";
import type { ImageUpload } from "@cap/web-domain";
import clsx from "clsx";
import { Building2, Plus } from "lucide-react";
import { useState } from "react";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import {
	compareOrganizationRoles,
	normalizeOrganizationRole,
	organizationRoleLabel,
} from "@/lib/permissions/roles";

export type OrganizationMemberData = {
	id: string;
	userId: string;
	role: string;
	image?: ImageUpload.ImageUrl | null;
	name: string | null;
	email: string;
};

type OrganizationIndicatorProps = {
	memberCount: number;
	members: OrganizationMemberData[];
	organizationName: string;
	canManageMembers: boolean;
	onAddVideos?: () => void;
};

export const OrganizationIndicator = ({
	memberCount,
	members,
	organizationName,
	canManageMembers,
	onAddVideos,
}: OrganizationIndicatorProps) => {
	const [open, setOpen] = useState(false);

	const previewMembers = members.slice(0, 3);

	return (
		<div className="flex gap-2 items-center">
			<Dialog open={open} onOpenChange={setOpen}>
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
							<Icon icon={Building2} size={16} className="text-fg-3" />
						)}
						{memberCount} {memberCount === 1 ? "member" : "members"}
					</AppButton>
				</DialogTrigger>
				<DialogContent aria-describedby={undefined} className="max-w-md">
					<DialogHeader>
						<DialogTitle>
							{organizationName} members{" "}
							<span className="font-normal tabular-nums text-fg-2">
								{memberCount}
							</span>
						</DialogTitle>
					</DialogHeader>

					<div className="p-5">
						<div className="flex flex-col">
							<div className="flex overflow-y-auto flex-col -mx-2.5 max-h-[min(60vh,480px)] custom-scroll">
								{members
									.sort((a, b) => compareOrganizationRoles(a.role, b.role))
									.map((member) => (
										<div
											key={member.id}
											className="flex gap-3 items-center px-2.5 py-1.5 min-h-10"
										>
											<SignedImageUrl
												image={member.image}
												name={member.name || member.email}
												className="size-7"
												letterClass="text-micro"
											/>
											<div className="flex-1 min-w-0">
												<p className="truncate text-ui text-fg-1">
													{member.name || member.email}
												</p>
												{member.name && (
													<p className="truncate text-caption text-fg-2">
														{member.email}
													</p>
												)}
											</div>
											<p
												className={clsx(
													"shrink-0 capitalize text-caption",
													normalizeOrganizationRole(member.role) === "owner"
														? "font-medium text-fg-1"
														: "text-fg-2",
												)}
											>
												{organizationRoleLabel(
													normalizeOrganizationRole(member.role) ?? "member",
												)}
											</p>
										</div>
									))}
							</div>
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
								asChild
								variant="primary"
								className="[@media(pointer:coarse)]:h-10"
							>
								<a href="/dashboard/settings/organization">Invite members</a>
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
