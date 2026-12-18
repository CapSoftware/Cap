"use client";

import { classNames } from "@cap/utils";
import type { Organisation } from "@cap/web-domain";
import * as SelectPrimitive from "@radix-ui/react-select";
import { motion } from "framer-motion";
import {
	ArrowLeft,
	ArrowUpRight,
	Check,
	ChevronDown,
	ChevronUp,
	RotateCw,
} from "lucide-react";
import Link from "next/link";
import { useEffect } from "react";
import { Icon } from "@/components/app-ui/icon";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import type { Organization, Spaces } from "../../dashboard-data";
import type { AnalyticsRange } from "../types";

interface HeaderProps {
	options: { value: AnalyticsRange; label: string }[];
	value: AnalyticsRange;
	onChange: (value: AnalyticsRange) => void;
	isLoading?: boolean;
	isFetching?: boolean;
	onRefresh?: () => void;
	organizations?: Organization[] | null;
	activeOrganization?: Organization | null;
	spacesData?: Spaces[] | null;
	selectedOrganizationId?: Organisation.OrganisationId | null;
	selectedSpaceId?: string | null;
	onOrganizationChange?: (organizationId: Organisation.OrganisationId) => void;
	onSpaceChange?: (spaceId: string | null) => void;
	hideCapsSelect?: boolean;
	capId?: string | null;
	capName?: string | null;
}

const chip =
	"flex items-center gap-2 h-9 max-sm:h-10 rounded-full border border-app-line bg-app-surface px-3.5 shadow-app-xs text-fg-1 transition-colors duration-150 ease-snap hover:bg-app-sunken focus-ring";

const iconChip = "justify-center shrink-0 w-9 max-sm:w-10 px-0";

export default function Header({
	options,
	value,
	onChange,
	isLoading,
	isFetching,
	onRefresh,
	organizations,
	activeOrganization,
	spacesData,
	selectedOrganizationId,
	selectedSpaceId,
	onOrganizationChange,
	onSpaceChange,
	hideCapsSelect = false,
	capId,
	capName,
}: HeaderProps) {
	useEffect(() => {
		const currentOrgId =
			selectedOrganizationId || activeOrganization?.organization.id;

		if (selectedSpaceId) {
			const space = spacesData?.find((s) => s.id === selectedSpaceId);
			if (!space || space.organizationId !== currentOrgId) {
				onSpaceChange?.(null);
			}
		}
	}, [
		selectedOrganizationId,
		selectedSpaceId,
		spacesData,
		activeOrganization,
		onSpaceChange,
	]);

	if (!activeOrganization) {
		return null;
	}

	const selectedOrgId =
		selectedOrganizationId || activeOrganization.organization.id;
	const selectedOrg =
		organizations?.find((org) => org.organization.id === selectedOrgId) ||
		activeOrganization;

	const orgSpaces = spacesData?.filter(
		(space) => space.organizationId === selectedOrgId,
	);
	// The primary space is the organization itself, which the first item
	// already covers.
	const listedSpaces = orgSpaces?.filter((space) => !space.primary);

	const handleOrgChange = (next: string) => {
		if (next.startsWith("space:")) {
			const spaceId = next.replace("space:", "");
			const space = orgSpaces?.find((s) => s.id === spaceId);
			if (space) {
				onSpaceChange?.(spaceId);
				onOrganizationChange?.(
					space.organizationId as Organisation.OrganisationId,
				);
			}
		} else {
			onSpaceChange?.(null);
			onOrganizationChange?.(next as Organisation.OrganisationId);
		}
	};

	const selectedSpace = selectedSpaceId
		? orgSpaces?.find((s) => s.id === selectedSpaceId)
		: null;

	const displayName = selectedSpace
		? selectedSpace.name
		: selectedOrg.organization.name;
	const displayIcon = selectedSpace
		? selectedSpace.iconUrl
		: selectedOrg.organization.iconUrl;

	const selectValue = selectedSpaceId
		? `space:${selectedSpaceId}`
		: activeOrganization.organization.id;

	return (
		<div className="flex flex-wrap gap-2 items-center">
			{capId && (
				<>
					<Link
						href="/dashboard/analytics"
						className={classNames(chip, iconChip)}
						aria-label="Back to all analytics"
					>
						<Icon icon={ArrowLeft} className="shrink-0 text-fg-2" />
					</Link>
					<a
						href={`/s/${capId}`}
						target="_blank"
						rel="noreferrer"
						className={classNames(
							chip,
							"group min-w-0 max-w-[min(420px,100%)] max-sm:flex-1",
						)}
					>
						<span className="flex justify-center items-center rounded-md size-5 shrink-0 bg-app-accent">
							<svg viewBox="0 0 12 12" className="size-2" aria-hidden="true">
								<path d="M3 1.8v8.4L10 6z" fill="white" />
							</svg>
						</span>
						{capName ? (
							<span className="flex-1 font-medium truncate text-ui text-fg-1">
								{capName}
							</span>
						) : (
							<span className="flex-1 w-32 h-4 rounded animate-pulse motion-reduce:animate-none bg-app-sunken" />
						)}
						<Icon
							icon={ArrowUpRight}
							size={14}
							className="transition-transform duration-150 ease-snap shrink-0 text-fg-2 group-hover:translate-x-px group-hover:-translate-y-px motion-reduce:transition-none"
						/>
						<span className="sr-only">(opens in a new tab)</span>
					</a>
				</>
			)}

			{!hideCapsSelect && (
				<SelectPrimitive.Root
					value={selectValue}
					onValueChange={handleOrgChange}
					disabled={isLoading}
				>
					<SelectPrimitive.Trigger
						aria-label={`Analytics for ${displayName}`}
						className={classNames(
							chip,
							"min-w-0 max-sm:flex-1 disabled:opacity-50 disabled:cursor-not-allowed",
						)}
					>
						<span aria-hidden="true" className="flex shrink-0">
							<SignedImageUrl
								image={displayIcon}
								name={displayName}
								className="size-5"
							/>
						</span>
						<span className="flex-1 font-medium text-left truncate text-ui text-fg-1 sm:max-w-[200px]">
							{displayName}
						</span>
						<SelectPrimitive.Icon className="flex shrink-0">
							<Icon icon={ChevronDown} className="text-fg-2" />
						</SelectPrimitive.Icon>
					</SelectPrimitive.Trigger>

					<SelectPrimitive.Portal>
						<SelectPrimitive.Content
							className="z-50 min-w-[220px] max-w-[min(320px,calc(100vw-32px))] max-h-[min(360px,var(--radix-select-content-available-height))] rounded-xl border border-app-line bg-app-raised shadow-app-pop overflow-hidden data-[state=open]:animate-in data-[state=closed]:animate-out data-[state=closed]:fade-out-0 data-[state=open]:fade-in-0 data-[state=closed]:zoom-out-95 data-[state=open]:zoom-in-95 data-[side=bottom]:slide-in-from-top-2 motion-reduce:animate-none"
							position="popper"
							sideOffset={6}
							collisionPadding={16}
						>
							<SelectPrimitive.ScrollUpButton className="flex justify-center items-center h-6 text-fg-2">
								<Icon icon={ChevronUp} />
							</SelectPrimitive.ScrollUpButton>
							<SelectPrimitive.Viewport className="p-1">
								<SelectItem
									value={activeOrganization.organization.id}
									label={activeOrganization.organization.name}
								>
									<span aria-hidden="true" className="flex shrink-0">
										<SignedImageUrl
											image={activeOrganization.organization.iconUrl}
											name={activeOrganization.organization.name}
											className="size-5"
										/>
									</span>
								</SelectItem>
								{listedSpaces && listedSpaces.length > 0 && (
									<SelectPrimitive.Group>
										<SelectPrimitive.Label className="px-2 pt-2.5 pb-1 text-caption text-fg-2">
											Spaces
										</SelectPrimitive.Label>
										{listedSpaces.map((space) => (
											<SelectItem
												key={space.id}
												value={`space:${space.id}`}
												label={space.name}
											>
												<span aria-hidden="true" className="flex shrink-0">
													<SignedImageUrl
														image={space.iconUrl}
														name={space.name}
														className="dashboard-space-icon size-5"
													/>
												</span>
											</SelectItem>
										))}
									</SelectPrimitive.Group>
								)}
							</SelectPrimitive.Viewport>
							<SelectPrimitive.ScrollDownButton className="flex justify-center items-center h-6 text-fg-2">
								<Icon icon={ChevronDown} />
							</SelectPrimitive.ScrollDownButton>
						</SelectPrimitive.Content>
					</SelectPrimitive.Portal>
				</SelectPrimitive.Root>
			)}

			<fieldset className="inline-flex items-center gap-0.5 p-0.5 m-0 min-w-0 rounded-full bg-app-sunken max-sm:order-last max-sm:grid max-sm:grid-cols-4 max-sm:w-full">
				<legend className="sr-only">Date range</legend>
				{options.map((option) => {
					const selected = option.value === value;
					return (
						<button
							key={option.value}
							type="button"
							aria-pressed={selected}
							onClick={() => onChange(option.value)}
							className={classNames(
								"relative h-8 max-sm:h-10 px-3 text-ui font-medium rounded-full transition-colors duration-150 ease-snap focus-ring",
								selected ? "text-fg-1" : "text-fg-2 hover:text-fg-1",
							)}
						>
							{selected && (
								<motion.span
									layoutId="analytics-range-pill"
									className="absolute inset-0 rounded-full bg-app-surface shadow-app-sm dark:bg-gray-5"
									transition={{ type: "spring", stiffness: 500, damping: 38 }}
								/>
							)}
							<span className="relative whitespace-nowrap">{option.label}</span>
						</button>
					);
				})}
			</fieldset>

			{onRefresh && (
				<>
					<button
						type="button"
						onClick={() => {
							if (isFetching) return;
							onRefresh();
						}}
						aria-disabled={isFetching || undefined}
						className={classNames(
							chip,
							iconChip,
							"aria-disabled:cursor-default",
						)}
						aria-label="Refresh analytics"
					>
						<Icon
							icon={RotateCw}
							className={classNames(
								"shrink-0 text-fg-2",
								isFetching &&
									"animate-spin [animation-duration:0.8s] motion-reduce:animate-none",
							)}
						/>
					</button>
					<output className="sr-only">{isFetching ? "Refreshing" : ""}</output>
				</>
			)}
		</div>
	);
}

function SelectItem({
	value,
	label,
	children,
}: {
	value: string;
	label: string;
	children: React.ReactNode;
}) {
	return (
		<SelectPrimitive.Item
			value={value}
			title={label}
			className="flex relative gap-2 items-center pr-8 pl-2 w-full min-w-0 h-8 rounded-md transition-colors duration-150 ease-snap cursor-pointer outline-none select-none max-sm:h-10 text-ui text-fg-1 data-[highlighted]:bg-app-hover data-[state=checked]:font-medium"
		>
			{children}
			<SelectPrimitive.ItemText className="flex-1 min-w-0 truncate">
				{label}
			</SelectPrimitive.ItemText>
			<SelectPrimitive.ItemIndicator className="flex absolute right-2.5">
				<Icon icon={Check} size={14} className="text-fg-2" />
			</SelectPrimitive.ItemIndicator>
		</SelectPrimitive.Item>
	);
}
