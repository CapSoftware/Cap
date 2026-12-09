"use client";

import { Avatar } from "@cap/ui";
import { useMutation } from "@tanstack/react-query";
import { useRouter } from "next/navigation";
import { useEffect, useState } from "react";
import { toast } from "sonner";
import { dismissTeamPathCard } from "@/actions/organization/team-path";
import { requestToJoinWorkspace } from "@/actions/organization/workspace-discovery";
import { trackEvent } from "@/app/utils/analytics";
import { AppButton } from "@/components/app-ui/button";
import type { DiscoverableWorkspace } from "@/lib/workspace-discovery";

function WorkspaceRow({
	workspace,
	onGone,
}: {
	workspace: DiscoverableWorkspace;
	onGone: () => void;
}) {
	const router = useRouter();
	const [requested, setRequested] = useState(workspace.requested);

	const ask = useMutation({
		mutationFn: () => requestToJoinWorkspace(workspace.id),
		onSuccess: (result) => {
			if (!result.ok) {
				toast.error(
					result.reason === "rate_limited"
						? "Too many requests. Try again later."
						: "This workspace isn't open to requests right now.",
				);
				if (result.reason === "unavailable") onGone();
				return;
			}
			if (result.status === "joined") {
				toast.success(`You joined ${workspace.name}`);
				onGone();
				router.refresh();
				return;
			}
			setRequested(true);
		},
		onError: () => toast.error("Your request couldn't be sent. Try again."),
	});

	return (
		<li className="flex gap-3 items-center min-w-0">
			<Avatar
				name={workspace.name}
				imageUrl={workspace.iconUrl}
				className="rounded-lg size-8 shrink-0"
				letterClass="text-ui"
			/>
			<div className="flex flex-col flex-1 gap-0.5 min-w-0">
				<p className="font-medium truncate text-ui text-fg-1">
					{workspace.name} is on Cap
				</p>
				<p className="text-caption text-fg-2 text-pretty">
					{requested
						? "Request sent. You'll be added once an admin approves it."
						: `People with a verified @${workspace.domain} email can ask to join.`}
				</p>
			</div>
			<AppButton
				variant="secondary"
				disabled={requested || ask.isPending}
				aria-busy={ask.isPending || undefined}
				onClick={() => ask.mutate()}
			>
				{requested ? "Requested" : ask.isPending ? "Asking..." : "Ask to join"}
			</AppButton>
		</li>
	);
}

export function WorkspaceDiscoveryCard({
	workspaces,
}: {
	workspaces: DiscoverableWorkspace[];
}) {
	const [hidden, setHidden] = useState(false);
	const [gone, setGone] = useState<string[]>([]);

	useEffect(() => {
		trackEvent("workspace_discovery_viewed", { workspaces: workspaces.length });
	}, [workspaces.length]);

	const visible = workspaces.filter(
		(workspace) => !gone.includes(workspace.id),
	);
	if (hidden || visible.length === 0) return null;

	const notNow = () => {
		setHidden(true);
		dismissTeamPathCard().catch(() => {});
	};

	return (
		<section
			aria-label="Workspaces you can join"
			className="flex flex-col gap-3 p-3 mb-6 rounded-xl border animate-in fade-in motion-reduce:animate-none border-app-line bg-app-surface"
		>
			<ul className="flex flex-col gap-3">
				{visible.map((workspace) => (
					<WorkspaceRow
						key={workspace.id}
						workspace={workspace}
						onGone={() => setGone((current) => [...current, workspace.id])}
					/>
				))}
			</ul>
			<div className="flex justify-end">
				<AppButton variant="ghost" onClick={notNow}>
					Not now
				</AppButton>
			</div>
		</section>
	);
}
