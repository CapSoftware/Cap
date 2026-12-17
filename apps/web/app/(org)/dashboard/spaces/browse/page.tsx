"use client";

import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuTrigger,
	Input,
} from "@cap/ui";
import {
	Ellipsis,
	Globe,
	Lock,
	Pencil,
	Plus,
	Search,
	Trash2,
} from "lucide-react";
import Link from "next/link";
import { useParams, useRouter } from "next/navigation";
import { useRef, useState } from "react";
import { toast } from "sonner";
import { deleteSpace } from "@/actions/organization/delete-space";
import { getSpaceMemberIds } from "@/actions/organization/get-space-member-ids";
import { SpacesIcon } from "@/app/(org)/dashboard/_components/spaces-icon";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import {
	normalizeOrganizationRole,
	normalizeSpaceRole,
	organizationRoleLabel,
	spaceRoleLabel,
} from "@/lib/permissions/roles";
import { ConfirmationDialog } from "../../_components/ConfirmationDialog";
import SpaceDialog, {
	type NewSpaceFormProps,
} from "../../_components/Navbar/SpaceDialog";
import { useDashboardContext } from "../../Contexts";
import type { Spaces } from "../../dashboard-data";

const plural = (count: number, word: string) =>
	`${count} ${word}${count === 1 ? "" : "s"}`;

export default function BrowseSpacesPage() {
	const { spacesData } = useDashboardContext();
	const [showSpaceDialog, setShowSpaceDialog] = useState(false);
	const [editSpace, setEditSpace] = useState<NewSpaceFormProps["space"]>(null);
	const [searchQuery, setSearchQuery] = useState("");
	// Edit loads the space's members before opening its form. Any newer
	// dialog action bumps this, so a slower lookup cannot take over a form
	// the user has opened since.
	const dialogRequest = useRef(0);

	const filteredSpaces = spacesData?.filter((space: Spaces) =>
		space.name.toLowerCase().includes(searchQuery.toLowerCase()),
	);
	const router = useRouter();
	const params = useParams();

	const [confirmOpen, setConfirmOpen] = useState(false);
	const [pendingDeleteSpace, setPendingDeleteSpace] = useState<Spaces | null>(
		null,
	);
	const [removing, setRemoving] = useState(false);

	const handleDeleteSpace = (space: Spaces) => {
		dialogRequest.current += 1;
		setPendingDeleteSpace(space);
		setConfirmOpen(true);
	};

	const handleEditSpace = async (space: Spaces) => {
		const request = ++dialogRequest.current;
		// Saving replaces the space's members with this list, so it must
		// start from the real ones.
		const members = await getSpaceMemberIds(space.id).catch(() => null);
		if (request !== dialogRequest.current) return;
		if (!members) {
			toast.error("Couldn't load this space's members");
			return;
		}
		setEditSpace({
			id: space.id,
			name: space.name,
			members,
			iconUrl: space.iconUrl ?? undefined,
			settings: space.settings,
			hasPassword: space.hasPassword,
			public: space.public,
		});
		setShowSpaceDialog(true);
	};

	const getRoleLabel = (role: Spaces["currentUserRole"]) => {
		const organizationRole = normalizeOrganizationRole(role);
		if (organizationRole) return organizationRoleLabel(organizationRole);
		const spaceRole = normalizeSpaceRole(role);
		return spaceRole ? spaceRoleLabel(spaceRole) : "Member";
	};

	const confirmRemoveSpace = async () => {
		if (!pendingDeleteSpace) return;
		setRemoving(true);
		try {
			const result = await deleteSpace(pendingDeleteSpace.id);
			if (result.success) {
				toast.success("Space deleted");
				router.refresh();
				if (params.spaceId === pendingDeleteSpace.id) {
					router.push("/dashboard");
				}
			} else {
				toast.error(result.error || "Couldn't delete the space");
			}
		} catch (error) {
			console.error("Error deleting space:", error);
			toast.error("Couldn't delete the space");
		} finally {
			setRemoving(false);
			setConfirmOpen(false);
			setPendingDeleteSpace(null);
		}
	};

	const trimmedQuery = searchQuery.trim();

	return (
		<>
			<div className="flex flex-wrap gap-x-6 gap-y-4 justify-between items-center mb-4 w-full">
				<p className="min-w-0 text-ui text-fg-2">
					Shared libraries for your teams and projects
				</p>
				<div className="flex gap-2 items-center w-full sm:w-auto">
					<div className="flex relative flex-1 sm:flex-none sm:w-64">
						<div className="flex absolute inset-y-0 left-3 z-10 items-center pointer-events-none">
							<Icon icon={Search} size={14} className="text-fg-3" />
						</div>
						<Input
							type="text"
							aria-label="Search spaces"
							placeholder="Search spaces"
							className="flex-1 pr-3 pl-8 w-full"
							value={searchQuery}
							onChange={(e) => setSearchQuery(e.target.value)}
						/>
					</div>
					<AppButton
						variant="primary"
						className="[@media(pointer:coarse)]:h-10"
						onClick={() => {
							dialogRequest.current += 1;
							setShowSpaceDialog(true);
						}}
					>
						<Icon icon={Plus} size={14} />
						Create space
					</AppButton>
				</div>
			</div>
			<div className="overflow-x-auto rounded-xl border shadow-app-xs border-app-line bg-app-surface">
				<table className="w-full table-fixed">
					<thead className="bg-app-bg">
						<tr className="text-left text-caption text-fg-2">
							<th scope="col" className="px-3 py-2.5 font-medium sm:px-5">
								Name
							</th>
							<th
								scope="col"
								className="hidden px-3 py-2.5 w-36 font-medium sm:px-5 sm:table-cell"
							>
								Members
							</th>
							<th
								scope="col"
								className="hidden px-3 py-2.5 w-28 font-medium sm:px-5 sm:table-cell"
							>
								Videos
							</th>
							<th scope="col" className="px-3 py-2.5 w-28 font-medium sm:px-5">
								Role
							</th>
							<th scope="col" className="px-2 py-2.5 w-14 sm:px-3">
								<span className="sr-only">Actions</span>
							</th>
						</tr>
					</thead>
					<tbody>
						{!spacesData && (
							<tr>
								<td
									colSpan={5}
									className="px-5 py-10 text-center border-t text-ui border-app-line text-fg-2"
								>
									<output>Loading spaces…</output>
								</td>
							</tr>
						)}
						{spacesData && filteredSpaces && filteredSpaces.length === 0 && (
							<tr>
								<td colSpan={5} className="px-5 py-10 border-t border-app-line">
									<div className="flex flex-col gap-2 items-center text-center">
										<p className="text-ui text-fg-2 [overflow-wrap:anywhere]">
											{trimmedQuery
												? `No spaces match “${trimmedQuery}”`
												: "No spaces yet"}
										</p>
										{searchQuery && (
											<AppButton
												variant="ghost"
												size="sm"
												onClick={() => setSearchQuery("")}
											>
												Clear search
											</AppButton>
										)}
									</div>
								</td>
							</tr>
						)}
						{filteredSpaces?.map((space: Spaces) => {
							const canManage = space.currentUserCanManage && !space.primary;
							return (
								<tr
									key={space.id}
									className="relative border-t transition-colors duration-150 cursor-pointer group border-app-line hover:bg-app-hover"
								>
									<td className="px-3 py-3 min-w-0 sm:px-5">
										<div className="flex gap-3 items-center min-w-0">
											<SignedImageUrl
												image={space.iconUrl}
												name={space.name}
												className="dashboard-space-icon relative flex-shrink-0 size-7"
												letterClass="text-sm"
											/>
											<div className="flex flex-col gap-0.5 min-w-0">
												<div className="flex gap-1.5 items-center min-w-0">
													<Link
														href={`/dashboard/spaces/${space.id}`}
														title={space.name}
														className="text-body font-medium text-fg-1 line-clamp-2 [overflow-wrap:anywhere] rounded-sm focus-ring after:absolute after:inset-0 after:content-['']"
													>
														{space.name}
													</Link>
													{space.hasPassword && (
														<span className="inline-flex shrink-0 text-fg-3">
															<Icon icon={Lock} size={14} />
															<span className="sr-only">
																Password protected
															</span>
														</span>
													)}
													{space.public && (
														<span className="inline-flex shrink-0 text-fg-3">
															<Icon icon={Globe} size={14} />
															<span className="sr-only">Public</span>
														</span>
													)}
												</div>
												<span className="tabular-nums text-caption text-fg-2 sm:hidden">
													{plural(space.memberCount, "member")} ·{" "}
													{plural(space.videoCount, "video")}
												</span>
											</div>
										</div>
									</td>
									<td className="hidden px-3 py-3 whitespace-nowrap tabular-nums text-ui text-fg-2 sm:px-5 sm:table-cell">
										{plural(space.memberCount, "member")}
									</td>
									<td className="hidden px-3 py-3 whitespace-nowrap tabular-nums text-ui text-fg-2 sm:px-5 sm:table-cell">
										{plural(space.videoCount, "video")}
									</td>
									<td className="px-3 py-3 sm:px-5">
										<span className="inline-flex items-center px-2 h-6 font-medium whitespace-nowrap rounded-full text-caption bg-app-sunken text-fg-2">
											{getRoleLabel(space.currentUserRole)}
										</span>
									</td>
									<td className="px-2 sm:px-3">
										{canManage ? (
											<div className="flex relative z-10 justify-end">
												<DropdownMenu modal={false}>
													<DropdownMenuTrigger asChild>
														<AppButton
															variant="ghost"
															square
															aria-label={`Options for ${space.name}`}
															className="opacity-0 transition-[opacity,background-color,color,transform] group-hover:opacity-100 group-focus-within:opacity-100 focus-visible:opacity-100 data-[state=open]:opacity-100 data-[state=open]:bg-app-hover [@media(hover:none)]:opacity-100 [@media(pointer:coarse)]:size-10"
														>
															<Icon icon={Ellipsis} size={16} />
														</AppButton>
													</DropdownMenuTrigger>
													<DropdownMenuContent align="end" className="min-w-40">
														<DropdownMenuItem
															onSelect={() => void handleEditSpace(space)}
														>
															<Icon icon={Pencil} size={14} />
															Edit
														</DropdownMenuItem>
														<DropdownMenuItem
															variant="danger"
															onSelect={() => handleDeleteSpace(space)}
														>
															<Icon icon={Trash2} size={14} />
															Delete
														</DropdownMenuItem>
													</DropdownMenuContent>
												</DropdownMenu>
											</div>
										) : (
											<div className="h-8" />
										)}
									</td>
								</tr>
							);
						})}
					</tbody>
				</table>
			</div>
			<SpaceDialog
				open={showSpaceDialog}
				onClose={() => {
					setShowSpaceDialog(false);
					setEditSpace(null);
				}}
				edit={!!editSpace}
				space={editSpace}
				onSpaceUpdated={() => {
					setShowSpaceDialog(false);
					setEditSpace(null);
					router.refresh();
				}}
			/>
			<ConfirmationDialog
				open={confirmOpen}
				icon={<Icon icon={SpacesIcon} size={16} />}
				title="Delete space"
				description={`${pendingDeleteSpace?.name ?? "This space"} and its folders will be removed. The videos stay in their owners' libraries.`}
				confirmLabel={removing ? "Deleting…" : "Delete space"}
				confirmVariant="destructive"
				cancelLabel="Cancel"
				loading={removing}
				onConfirm={confirmRemoveSpace}
				onCancel={() => {
					setConfirmOpen(false);
					setPendingDeleteSpace(null);
				}}
			/>
		</>
	);
}
