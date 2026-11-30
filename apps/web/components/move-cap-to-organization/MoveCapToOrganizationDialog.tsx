"use client";

import {
	Avatar,
	Button,
	Dialog,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "@cap/ui";
import type { Organisation, Video } from "@cap/web-domain";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import clsx from "clsx";
import { Building2, Check } from "lucide-react";
import { useState } from "react";
import { toast } from "sonner";
import { moveCapToOrganization } from "@/actions/videos/move-to-organization";
import {
	capOrganizationMoveOptionsQueryKey,
	useCapOrganizationMoveOptions,
} from "./use-cap-organization-move-options";

export default function MoveCapToOrganizationDialog({
	open,
	onOpenChange,
	videoId,
	hasInheritedPassword = false,
	onMoved,
}: {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	videoId: Video.VideoId;
	hasInheritedPassword?: boolean;
	onMoved?: () => void;
}) {
	const queryClient = useQueryClient();
	const options = useCapOrganizationMoveOptions(videoId, {
		enabled: open,
		refetchOnMount: "always",
	});
	const [pickedId, setPickedId] = useState<Organisation.OrganisationId | null>(
		null,
	);

	const data = options.data;
	const sourceName = data?.currentOrganizationName ?? "this organization";
	const available =
		data && !data.blockedReason
			? data.destinations.filter((destination) => !destination.blockedReason)
			: [];
	const selectedId =
		pickedId ?? (available.length === 1 ? (available[0]?.id ?? null) : null);
	const selected = available.find(
		(destination) => destination.id === selectedId,
	);

	const move = useMutation({
		mutationFn: async (organizationId: Organisation.OrganisationId) => {
			const result = await moveCapToOrganization({ videoId, organizationId });
			if (!result.success) throw new Error(result.error);
			return result;
		},
		onSuccess: (result) => {
			toast.success(`Moved to ${result.organizationName}`);
			void queryClient.invalidateQueries({
				queryKey: capOrganizationMoveOptionsQueryKey(videoId),
			});
			setPickedId(null);
			onOpenChange(false);
			onMoved?.();
		},
		onError: (error) => {
			toast.error(error.message || "Couldn't move this Cap");
		},
	});

	const handleOpenChange = (next: boolean) => {
		if (move.isPending) return;
		if (!next) setPickedId(null);
		onOpenChange(next);
	};

	return (
		<Dialog open={open} onOpenChange={handleOpenChange}>
			<DialogContent className="p-0 w-[calc(100%-20px)] max-w-md rounded-xl border bg-gray-2 border-gray-4">
				<DialogHeader
					icon={<Building2 className="size-3.5" />}
					description={`Move this Cap out of ${sourceName} and into another organization you're in.`}
				>
					<DialogTitle>Move to organization</DialogTitle>
				</DialogHeader>

				<div className="flex flex-col gap-4 p-5">
					{options.isPending ? (
						<p className="py-4 text-sm text-center text-gray-10">
							Loading your organizations...
						</p>
					) : options.isError || !data ? (
						<p className="py-4 text-sm text-center text-gray-10">
							Couldn't load your organizations. Close this and try again.
						</p>
					) : data.destinations.length === 0 ? (
						<p className="py-4 text-sm text-center text-gray-10">
							You're only in {sourceName}. Join or create another organization
							to move Caps into it.
						</p>
					) : (
						<>
							{data.blockedReason && (
								<p className="px-3 py-2 text-sm rounded-lg bg-gray-3 text-gray-11">
									{data.blockedReason}.
								</p>
							)}
							<fieldset className="flex flex-col gap-1 min-w-0">
								<legend className="mb-2 text-sm font-medium text-gray-12">
									Move to
								</legend>
								{data.destinations.map((destination) => {
									const disabled =
										Boolean(data.blockedReason) ||
										Boolean(destination.blockedReason) ||
										move.isPending;
									const isSelected = destination.id === selectedId;
									return (
										<button
											type="button"
											key={destination.id}
											disabled={disabled}
											aria-pressed={isSelected}
											onClick={() => setPickedId(destination.id)}
											className={clsx(
												"flex gap-3 items-center px-3 py-2 w-full text-left rounded-lg border transition-colors",
												isSelected
													? "border-gray-8 bg-gray-3"
													: "border-gray-4 hover:bg-gray-3",
												disabled && !isSelected && "opacity-60",
												disabled ? "cursor-not-allowed" : "cursor-pointer",
											)}
										>
											<Avatar
												name={destination.name}
												className="shrink-0 size-6"
												letterClass="text-xs"
											/>
											<span className="flex-1 min-w-0">
												<span className="block text-sm truncate text-gray-12">
													{destination.name}
												</span>
												{destination.blockedReason && (
													<span className="block text-xs text-gray-10">
														{destination.blockedReason}
													</span>
												)}
											</span>
											{isSelected && (
												<Check className="shrink-0 size-4 text-gray-12" />
											)}
										</button>
									);
								})}
							</fieldset>
							<ul className="flex flex-col gap-1.5 text-xs list-disc pl-4 text-gray-10">
								<li>The share link and comments stay the same.</li>
								<li>It leaves its folder and any spaces in {sourceName}.</li>
								<li>
									Views so far stay in {sourceName}'s analytics, so its view
									count starts again.
								</li>
								{hasInheritedPassword && (
									<li>
										A password it gets from a space or folder in {sourceName}{" "}
										stops applying.
									</li>
								)}
							</ul>
						</>
					)}
				</div>

				<DialogFooter className="p-5 border-t border-gray-4">
					<Button
						variant="gray"
						size="sm"
						disabled={move.isPending}
						onClick={() => handleOpenChange(false)}
					>
						Cancel
					</Button>
					<Button
						variant="dark"
						size="sm"
						spinner={move.isPending}
						disabled={!selected || move.isPending}
						onClick={() => {
							if (selected) move.mutate(selected.id);
						}}
					>
						{selected ? `Move to ${selected.name}` : "Move"}
					</Button>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
}
