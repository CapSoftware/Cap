"use client";

import { Avatar, Button } from "@cap/ui";
import { useMutation } from "@tanstack/react-query";
import { useRouter } from "next/navigation";
import { useEffect, useState } from "react";
import { toast } from "sonner";
import { dismissTeamPathCard } from "@/actions/organization/team-path";
import { requestToJoinWorkspace } from "@/actions/organization/workspace-discovery";
import { trackEvent } from "@/app/utils/analytics";
import type { DiscoverableWorkspace } from "@/lib/workspace-discovery";

export function WorkspaceDiscoveryCard({
	workspace,
}: {
	workspace: DiscoverableWorkspace;
}) {
	const router = useRouter();
	const [hidden, setHidden] = useState(false);
	const [requested, setRequested] = useState(workspace.requested);

	useEffect(() => {
		trackEvent("workspace_discovery_viewed", {
			requested: workspace.requested,
		});
	}, [workspace.requested]);

	const ask = useMutation({
		mutationFn: () => requestToJoinWorkspace(workspace.id),
		onSuccess: (result) => {
			if (!result.ok) {
				toast.error(
					result.reason === "rate_limited"
						? "Too many requests. Try again later."
						: "This workspace isn't open to requests right now.",
				);
				if (result.reason === "unavailable") setHidden(true);
				return;
			}
			if (result.status === "joined") {
				toast.success(`You joined ${workspace.name}`);
				setHidden(true);
				router.refresh();
				return;
			}
			setRequested(true);
		},
		onError: () => toast.error("Your request couldn't be sent. Try again."),
	});

	if (hidden) return null;

	const notNow = () => {
		setHidden(true);
		dismissTeamPathCard().catch(() => {});
	};

	return (
		<section
			aria-label="Workspace you can join"
			className="flex flex-col gap-3 p-4 mb-6 rounded-xl border shadow-[0_1px_2px_rgba(0,0,0,0.04)] animate-in fade-in border-gray-3 bg-gray-1 sm:flex-row sm:items-center"
		>
			<div className="flex flex-1 gap-3 items-start min-w-0 sm:items-center">
				<Avatar
					name={workspace.name}
					imageUrl={workspace.iconUrl}
					className="rounded-lg size-9 shrink-0"
					letterClass="text-sm"
				/>
				<div className="flex flex-col min-w-0">
					<p className="text-sm font-medium leading-5 text-gray-12">
						{workspace.name} is on Cap
					</p>
					<p className="text-[13px] leading-5 text-gray-10 text-pretty">
						{requested
							? "Request sent. You'll be added once an admin approves it."
							: `People with a verified @${workspace.domain} email can ask to join.`}
					</p>
				</div>
			</div>
			<div className="flex gap-2 justify-end shrink-0">
				<Button type="button" size="sm" variant="gray" onClick={notNow}>
					Not now
				</Button>
				<Button
					type="button"
					size="sm"
					variant="dark"
					disabled={requested || ask.isPending}
					spinner={ask.isPending}
					onClick={() => ask.mutate()}
				>
					{requested ? "Requested" : "Ask to join"}
				</Button>
			</div>
		</section>
	);
}
