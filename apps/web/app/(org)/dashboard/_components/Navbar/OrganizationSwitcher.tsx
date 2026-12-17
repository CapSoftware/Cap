"use client";

import {
	Button,
	Command,
	CommandEmpty,
	CommandGroup,
	CommandInput,
	CommandItem,
	commandScore,
	Dialog,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "@cap/ui";
import clsx from "clsx";
import { Check, Plus } from "lucide-react";
import { useRouter } from "next/navigation";
import { useMemo, useRef, useState } from "react";
import { Icon } from "@/components/app-ui/icon";
import { NewOrganization } from "@/components/forms/NewOrganization";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import { useDashboardContext } from "../../Contexts";
import { updateActiveOrganization } from "./server";

export function OrganizationSwitcherList({
	onDone,
	onCreate,
}: {
	onDone: () => void;
	onCreate: () => void;
}) {
	const { organizationData: orgData, activeOrganization: activeOrg } =
		useDashboardContext();
	const router = useRouter();
	const [switching, setSwitching] = useState(false);
	const [switchError, setSwitchError] = useState<string | null>(null);
	const organizationSearchText = useMemo(
		() =>
			new Map(
				(orgData ?? []).map(({ organization }) => [
					organization.id.toLowerCase(),
					organization.name.trim().toLowerCase(),
				]),
			),
		[orgData],
	);

	return (
		<Command
			label="Organizations"
			filter={(value, search) =>
				commandScore(organizationSearchText.get(value) ?? value, search)
			}
		>
			<CommandInput
				placeholder="Search organizations"
				onValueChange={() => setSwitchError(null)}
				className="text-ui placeholder:text-fg-3"
			/>
			{switchError && (
				<p
					role="alert"
					className="px-3 py-2 break-words text-ui text-app-danger-text"
				>
					{switchError}
				</p>
			)}
			<CommandEmpty className="py-6 text-center text-ui text-fg-2">
				No organizations found
			</CommandEmpty>
			<CommandGroup
				aria-busy={switching}
				className="overflow-y-auto overscroll-contain max-h-[min(60vh,440px)]"
			>
				{orgData?.map((organization) => {
					const isSelected =
						activeOrg?.organization.id === organization.organization.id;
					return (
						<CommandItem
							className={clsx(
								"gap-2 px-2 min-h-8 rounded-lg transition-colors duration-100 text-ui [@media(pointer:coarse)]:min-h-10 data-[selected=true]:bg-app-press data-[selected=true]:text-fg-1",
								isSelected ? "font-medium text-fg-1" : "text-fg-2",
							)}
							key={`${organization.organization.name}-organization-${organization.organization.id}`}
							value={organization.organization.id}
							onSelect={async () => {
								if (switching) return;
								if (isSelected) {
									onDone();
									return;
								}
								setSwitchError(null);
								setSwitching(true);
								try {
									await updateActiveOrganization(organization.organization.id);
								} catch {
									setSwitchError(
										`Couldn't switch to ${organization.organization.name}. Try again.`,
									);
									return;
								} finally {
									setSwitching(false);
								}
								onDone();
								router.push("/dashboard/caps");
							}}
						>
							<SignedImageUrl
								image={organization.organization.iconUrl}
								name={organization.organization.name}
								letterClass="text-micro"
								className="relative flex-shrink-0 size-5"
							/>
							<span
								title={organization.organization.name}
								className="flex-1 min-w-0 truncate"
							>
								{organization.organization.name}
							</span>
							{isSelected && (
								<Icon
									icon={Check}
									size={16}
									className="ml-auto shrink-0 text-fg-1"
								/>
							)}
						</CommandItem>
					);
				})}
			</CommandGroup>
			<div className="p-1 border-t border-app-line">
				<button
					type="button"
					onClick={onCreate}
					className="flex gap-2 items-center px-2 w-full h-8 rounded-lg transition-colors duration-150 outline-none text-ui text-fg-2 hover:bg-app-hover hover:text-fg-1 focus-visible:bg-app-press focus-visible:text-fg-1 [@media(pointer:coarse)]:h-10"
				>
					<span className="flex justify-center items-center rounded-md size-5 bg-app-sunken text-fg-2">
						<Icon icon={Plus} size={12} />
					</span>
					New organization
				</button>
			</div>
		</Command>
	);
}

export function NewOrganizationDialog({
	open,
	onOpenChange,
}: {
	open: boolean;
	onOpenChange: (open: boolean) => void;
}) {
	const formRef = useRef<HTMLFormElement | null>(null);
	const [createLoading, setCreateLoading] = useState(false);
	const [organizationName, setOrganizationName] = useState("");

	return (
		<Dialog open={open} onOpenChange={onOpenChange}>
			<DialogContent className="max-w-md">
				<DialogHeader description="Share caps with a new team.">
					<DialogTitle>New organization</DialogTitle>
				</DialogHeader>
				<div className="p-5">
					<NewOrganization
						setCreateLoading={setCreateLoading}
						onOrganizationCreated={() => onOpenChange(false)}
						formRef={formRef}
						onNameChange={setOrganizationName}
					/>
				</div>
				<DialogFooter>
					<Button variant="gray" size="md" onClick={() => onOpenChange(false)}>
						Cancel
					</Button>
					<Button
						variant="dark"
						size="md"
						disabled={createLoading || !organizationName.trim().length}
						spinner={createLoading}
						onClick={() => formRef.current?.requestSubmit()}
						type="submit"
					>
						{createLoading ? "Creating..." : "Create"}
					</Button>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
}
