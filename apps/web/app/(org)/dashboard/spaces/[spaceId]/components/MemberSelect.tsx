"use client";

import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuTrigger,
} from "@cap/ui";
import type { ImageUpload } from "@cap/web-domain";
import clsx from "clsx";
import { ChevronDown, Plus, X } from "lucide-react";
import { forwardRef, useEffect, useRef, useState } from "react";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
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
	/** Leave the chosen people out, for callers that list them themselves. */
	hideSelected?: boolean;
}

export const MemberSelect = forwardRef<HTMLDivElement, MemberSelectProps>(
	(
		{
			disabled = false,
			className = "",
			placeholder = "Add a member…",
			selected = [],
			onSelect,
			canManageMembers,
			showEmptyIfNoMembers = false,
			emptyMessage = "No members in your organization",
			hideSelected = false,
			...props
		},
		ref,
	) => {
		const [isOpen, setIsOpen] = useState(false);

		const containerRef = useRef<HTMLDivElement>(null);
		const triggerWidth = useRef<number>(0);
		const triggerRef = useRef<HTMLButtonElement>(null);
		const { activeOrganization } = useDashboardContext();

		// Generate options from organization members if no external options provided
		const { user } = useDashboardContext();

		const trueActiveOrgMembers = activeOrganization?.members.filter(
			(m) => m.user?.id !== user?.id,
		);

		// Only show members that can be added (not already selected and not the current user)
		const orgMemberOptions =
			trueActiveOrgMembers
				?.filter((m) => !selected.some((s) => s.value === m.user?.id))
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
			if (triggerRef.current) {
				triggerWidth.current = triggerRef.current.offsetWidth;
			}
		}, []);

		const handleSelect = (option: TagOption) => {
			if (!(selected ?? []).some((tag) => tag.value === option.value)) {
				onSelect([...(selected ?? []), option]);
				setIsOpen(true);
			}
		};

		const handleRemove = (tag: TagOption) => {
			onSelect((selected ?? []).filter((t) => t.value !== tag.value));
		};

		return (
			<div
				ref={ref || containerRef}
				className={clsx(
					"relative flex flex-col flex-wrap items-center flex-grow",
					!hideSelected &&
						"p-1.5 min-h-11 rounded-lg border border-app-line-strong bg-app-surface",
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
							"flex relative w-full",
							"h-8 [@media(pointer:coarse)]:h-10",
							!hideSelected && selected.length >= 1 && "mb-1.5",
						)}
					>
						<DropdownMenu open={isOpen} onOpenChange={setIsOpen}>
							<DropdownMenuTrigger asChild>
								<button
									ref={triggerRef}
									type="button"
									className={clsx(
										"flex flex-1 justify-between items-center h-full text-left transition-colors duration-150 cursor-pointer focus-ring",
										hideSelected
											? "px-3 rounded-lg border border-app-line-strong bg-app-surface text-ui text-fg-2 hover:border-[var(--gray-a8)] hover:text-fg-1"
											: "px-2.5 rounded-md bg-app-sunken text-ui text-fg-2 hover:bg-app-hover hover:text-fg-1",
									)}
								>
									<span className="truncate">{placeholder}</span>
									<ChevronDown
										aria-hidden
										className={clsx(
											"ml-1 shrink-0 transition-transform duration-150 motion-reduce:transition-none",
											"text-fg-3",
											isOpen ? "rotate-180" : "rotate-0",
										)}
										size={16}
									/>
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
										className="flex gap-2 justify-start items-center cursor-pointer"
									>
										<SignedImageUrl
											name={opt.label}
											image={opt.image}
											className="w-5 h-5"
											letterClass="text-micro"
										/>
										{opt.label}
									</DropdownMenuItem>
								))}
							</DropdownMenuContent>
						</DropdownMenu>
					</div>
				)}

				{/* Selected members list */}
				{!hideSelected && selected.length > 0 && (
					<div className="flex flex-wrap gap-1.5 justify-start w-full">
						{selected.map((tag) => (
							<div
								key={tag.value}
								className="flex gap-1.5 items-center py-1 pr-1 pl-1.5 min-w-0 max-w-full rounded-md bg-app-sunken"
							>
								<div className="flex gap-2 items-center pr-1 min-w-0">
									<SignedImageUrl
										name={tag.label}
										image={tag.image}
										className="w-5 h-5"
										letterClass="text-micro"
									/>
									<p className="truncate text-ui text-fg-1">{tag.label}</p>
								</div>
								{/* Only show remove button if user can manage members and this isn't the current user */}
								{canManageMembers && tag.value !== user?.id && (
									<button
										type="button"
										onClick={() => handleRemove(tag)}
										className="flex justify-center items-center rounded transition-colors duration-150 cursor-pointer shrink-0 size-5 text-fg-3 hover:bg-app-hover hover:text-fg-1 focus-ring [@media(pointer:coarse)]:size-7"
										aria-label={`Remove ${tag.label}`}
									>
										<Icon icon={X} size={14} />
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
		<p className="text-center text-ui text-fg-2">{message}</p>
		{showUpgradeButton && (
			<AppButton asChild variant="dark" size="sm">
				<a href="/dashboard/settings/organization" onClick={onButtonClick}>
					<Icon icon={Plus} size={14} />
					Invite members
				</a>
			</AppButton>
		)}
	</div>
);
