"use client";

import {
	Button,
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuTrigger,
} from "@cap/ui";
import type { ImageUpload } from "@cap/web-domain";
import { faPlus } from "@fortawesome/free-solid-svg-icons/faPlus";
import { faXmark } from "@fortawesome/free-solid-svg-icons/faXmark";
import clsx from "clsx";
import { ChevronDown } from "lucide-react";
import { forwardRef, useEffect, useRef, useState } from "react";
import { FontAwesomeIcon } from "@/components/FontAwesomeIcon";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import { useDashboardContext } from "../../../Contexts";

// Define types for organization member objects
type UserObject = {
	id: string;
	email: string;
	name: string | null;
	image: ImageUpload.ImageUrl | null;
};

type OrganizationMember = {
	id: string;
	user: UserObject;
};

export interface TagOption {
	value: string;
	label: string;
	image?: ImageUpload.ImageUrl;
}

interface MemberSelectProps {
	placeholder?: string;
	disabled?: boolean;
	className?: string;
	selected: TagOption[];
	onSelect: (selected: TagOption[]) => void;
	canManageMembers?: boolean;
	showEmptyIfNoMembers?: boolean;
	emptyMessage?: string;
}

export const MemberSelect = forwardRef<HTMLDivElement, MemberSelectProps>(
	(
		{
			disabled = false,
			className = "",
			placeholder = "Add Member...",
			selected = [],
			onSelect,
			canManageMembers,
			showEmptyIfNoMembers = false,
			emptyMessage = "No members in your organization",
			...props
		},
		ref,
	) => {
		const [isOpen, setIsOpen] = useState(false);

		const containerRef = useRef<HTMLDivElement>(null);
		const triggerRef = useRef<HTMLButtonElement>(null);
		const { activeOrganization } = useDashboardContext();

		// Generate options from organization members if no external options provided
		const { user } = useDashboardContext();

		const trueActiveOrgMembers = activeOrganization?.members.filter(
			(m) => m.user?.id !== user?.id,
		);

		// Only show members that can be added (not already selected and not the current user)
		const selectedIds = new Set(selected.map((tag) => tag.value));
		const orgMemberOptions =
			trueActiveOrgMembers
				?.filter((m) => m.user && !selectedIds.has(m.user.id))
				.map((m) => {
					// Cast to our known type for proper type safety
					const member = m as unknown as OrganizationMember;
					const userObj = member.user;
					return {
						value: userObj.id,
						label: userObj.name || userObj.email,
						image: userObj.image || undefined,
					};
				}) || [];

		useEffect(() => {
			if (disabled) setIsOpen(false);
		}, [disabled]);

		const handleSelect = (option: TagOption) => {
			if (!disabled && !selectedIds.has(option.value)) {
				onSelect([...(selected ?? []), option]);
			}
		};

		const handleRemove = (tag: TagOption) => {
			onSelect((selected ?? []).filter((t) => t.value !== tag.value));
		};

		return (
			<div
				ref={ref || containerRef}
				className={clsx(
					"relative flex flex-col flex-wrap p-2 items-center min-h-[52px] flex-grow border border-gray-5 rounded-2xl bg-gray-1",
					className,
					disabled && "pointer-events-none",
				)}
				aria-disabled={disabled}
				{...props}
			>
				{!showEmptyIfNoMembers && trueActiveOrgMembers?.length === 0 && (
					<EmptyMessage
						message="No members in your organization"
						showUpgradeButton={true}
						onButtonClick={() => setIsOpen(false)}
					/>
				)}

				{/* Empty state when no members in organization */}
				{showEmptyIfNoMembers && trueActiveOrgMembers?.length === 0 && (
					<div className="py-3">
						<EmptyMessage
							message="No members in your organization"
							showUpgradeButton={true}
							onButtonClick={() => setIsOpen(false)}
						/>
					</div>
				)}

				{/* Empty state when no members added to space */}
				{showEmptyIfNoMembers &&
					trueActiveOrgMembers &&
					trueActiveOrgMembers.length > 0 &&
					selected.length === 0 && (
						<EmptyMessage
							message="No members have been added to this space"
							showUpgradeButton={false}
							onButtonClick={() => setIsOpen(false)}
						/>
					)}

				{/* Member dropdown - only show if user can manage members */}
				{canManageMembers && orgMemberOptions.length > 0 && (
					<div
						className={clsx(
							"flex relative w-full h-[40px]",
							selected.length >= 1 && "mb-2",
						)}
					>
						<DropdownMenu open={!disabled && isOpen} onOpenChange={setIsOpen}>
							<DropdownMenuTrigger
								asChild
								disabled={disabled}
								onClick={(event) => {
									if (!disabled && event.detail === 0) setIsOpen(true);
								}}
							>
								<button
									type="button"
									ref={triggerRef}
									className="flex flex-1 items-center px-2 h-full rounded-xl border transition-colors cursor-pointer bg-gray-3 border-gray-4 hover:bg-gray-5 group hover:border-gray-6"
								>
									<span className="flex flex-1 justify-between items-center p-0 h-full bg-transparent border-0 placeholder:text-gray-10 w-fit group-hover:placeholder:text-gray-12">
										<span className="text-[13px] text-gray-12">
											{placeholder}
										</span>
										<ChevronDown
											className={clsx(
												"ml-1 transition-transform duration-150 text-gray-9",
												isOpen ? "rotate-180" : "rotate-0",
											)}
											size={18}
											tabIndex={-1}
										/>
									</span>
								</button>
							</DropdownMenuTrigger>
							<DropdownMenuContent
								style={{
									width: triggerRef.current?.offsetWidth,
								}}
								sideOffset={8}
								align="start"
								collisionPadding={16}
								className="max-h-[min(20rem,var(--radix-dropdown-menu-content-available-height))] overflow-y-auto"
							>
								{orgMemberOptions.map((opt) => (
									<DropdownMenuItem
										onClick={() => {
											handleSelect(opt);
											setIsOpen(false);
										}}
										key={opt.value}
										className="flex gap-2 items-center justify-start p-1.5 text-[13px] rounded-xl cursor-pointer"
									>
										<SignedImageUrl
											name={opt.label}
											image={opt.image}
											className="w-5 h-5"
											letterClass="text-[11px]"
										/>
										{opt.label}
									</DropdownMenuItem>
								))}
							</DropdownMenuContent>
						</DropdownMenu>
					</div>
				)}

				{/* Selected members list */}
				{selected.length > 0 && (
					<div className="flex flex-wrap gap-2 justify-start w-full">
						{selected.map((tag) => (
							<div
								key={tag.value}
								className="flex gap-4 items-center hover:scale-[1.02] transition-transform h-full px-2 py-1.5 min-h-full text-xs rounded-xl bg-gray-3 text-gray-11 wobble"
							>
								<div className="flex gap-2 items-center">
									<SignedImageUrl
										name={tag.label}
										image={tag.image}
										className="w-5 h-5"
										letterClass="text-[11px]"
									/>
									<p className="truncate text-[13px] text-gray-12">
										{tag.label}
									</p>
								</div>
								{/* Only show remove button if user can manage members and this isn't the current user */}
								{canManageMembers && tag.value !== user?.id && (
									<button
										type="button"
										disabled={disabled}
										onClick={() => handleRemove(tag)}
										className="flex justify-center items-center rounded-full transition-colors cursor-pointer size-6 bg-gray-6 hover:bg-gray-7"
										aria-label={`Remove ${tag.label}`}
									>
										<FontAwesomeIcon
											className="text-gray-12 size-3"
											icon={faXmark}
										/>
									</button>
								)}
							</div>
						))}
					</div>
				)}
			</div>
		);
	},
);

interface EmptyMessageProps {
	message: string;
	showUpgradeButton?: boolean;
	onButtonClick?: () => void;
}

const EmptyMessage: React.FC<EmptyMessageProps> = ({
	message,
	showUpgradeButton = false,
	onButtonClick,
}) => (
	<div className="flex flex-col gap-2 justify-center items-center py-2 h-full">
		<p className="text-sm text-center text-gray-10">{message}</p>
		{showUpgradeButton && (
			<Button
				href="/dashboard/settings/organization"
				variant="dark"
				size="xs"
				onClick={onButtonClick}
			>
				<FontAwesomeIcon className="size-3" icon={faPlus} />
				Invite members
			</Button>
		)}
	</div>
);
