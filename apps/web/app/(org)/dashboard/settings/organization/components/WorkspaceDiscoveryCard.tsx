"use client";

import { Select, Switch } from "@cap/ui";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { format } from "date-fns";
import { useRouter, useSearchParams } from "next/navigation";
import { useEffect, useState } from "react";
import { toast } from "sonner";
import {
	decideJoinRequest,
	getWorkspaceDiscovery,
	updateWorkspaceDiscovery,
} from "@/actions/organization/workspace-discovery";
import { updateActiveOrganization } from "@/app/(org)/dashboard/_components/Navbar/server";
import { useDashboardContext } from "@/app/(org)/dashboard/Contexts";
import { AppButton } from "@/components/app-ui/button";
import {
	SettingsCard,
	SettingsRow,
	SettingsSection,
} from "../_components/settings-ui";

export function WorkspaceDiscoveryCard() {
	const router = useRouter();
	const searchParams = useSearchParams();
	const { activeOrganization, organizationData } = useDashboardContext();
	const organizationId = activeOrganization?.organization.id;
	const queryClient = useQueryClient();
	const queryKey = ["workspace-discovery", organizationId];
	const [selectedDomain, setSelectedDomain] = useState<string | null>(null);
	const linkedOrganizationId = searchParams.get("organizationId");

	useEffect(() => {
		if (!linkedOrganizationId || linkedOrganizationId === organizationId)
			return;
		const linked = organizationData?.find(
			(entry) => entry.organization.id === linkedOrganizationId,
		);
		if (!linked) return;
		updateActiveOrganization(linked.organization.id)
			.then(() => router.refresh())
			.catch(() => {});
	}, [linkedOrganizationId, organizationId, organizationData, router]);

	const { data } = useQuery({
		queryKey,
		queryFn: () =>
			organizationId ? getWorkspaceDiscovery(organizationId) : null,
		enabled: Boolean(organizationId),
		retry: false,
		staleTime: 30 * 1000,
	});

	const update = useMutation({
		mutationFn: (input: { domain: string | null; autoApprove: boolean }) => {
			if (!organizationId) throw new Error("No active organization");
			return updateWorkspaceDiscovery({ organizationId, ...input });
		},
		onSuccess: (result) => {
			if (!result.ok) {
				toast.error(
					result.reason === "domain"
						? "You can only use a domain you have a verified email on."
						: "This setting isn't available right now.",
				);
			}
			queryClient.invalidateQueries({ queryKey });
		},
		onError: () => toast.error("The setting couldn't be saved. Try again."),
	});

	const decide = useMutation({
		mutationFn: (input: {
			requestId: string;
			decision: "approve" | "decline";
		}) => decideJoinRequest(input),
		onSuccess: (result) => {
			if (result.ok && result.status === "revoked") {
				toast.message("That person no longer has a verified email here.");
			}
			if (result.ok && result.status === "approved") router.refresh();
			queryClient.invalidateQueries({ queryKey });
		},
		onError: () => toast.error("The request couldn't be updated. Try again."),
	});

	if (!data || !data.available) return null;

	const domain =
		data.domain ??
		(selectedDomain && data.domainOptions.includes(selectedDomain)
			? selectedDomain
			: (data.domainOptions[0] ?? null));
	const enabled = data.domain !== null;
	const canEnable = data.domainOptions.length > 0;

	return (
		<SettingsSection
			anchor="discovery"
			title="Find by email domain"
			className="mt-8"
		>
			<SettingsCard>
				<SettingsRow
					title={
						domain
							? `Let people at ${domain} find this workspace`
							: "Let your colleagues find this workspace"
					}
					description={
						canEnable
							? `People with a verified @${domain} email can see this workspace and ask to join. They join as members without a Pro seat.`
							: "Sign in with a verified work email to turn this on."
					}
					control={
						<>
							{data.domainOptions.length > 1 && (
								<Select
									value={domain ?? undefined}
									placeholder="Domain"
									options={data.domainOptions.map((option) => ({
										value: option,
										label: `@${option}`,
									}))}
									size="sm"
									variant="gray"
									disabled={update.isPending}
									onValueChange={(next) => {
										setSelectedDomain(next);
										if (enabled)
											update.mutate({
												domain: next,
												autoApprove: data.autoApprove,
											});
									}}
								/>
							)}
							<Switch
								aria-label="Let people find this workspace"
								checked={enabled}
								disabled={!canEnable || update.isPending}
								onCheckedChange={(checked) =>
									update.mutate({
										domain: checked ? domain : null,
										autoApprove: false,
									})
								}
							/>
						</>
					}
				/>
				{enabled && (
					<SettingsRow
						title="Approve requests automatically"
						description="Anyone with a verified email on this domain joins straight away. Admins can still remove members."
						control={
							<Switch
								aria-label="Approve requests automatically"
								checked={data.autoApprove}
								disabled={update.isPending}
								onCheckedChange={(checked) =>
									update.mutate({ domain: data.domain, autoApprove: checked })
								}
							/>
						}
					/>
				)}
				{data.requests.map((request) => (
					<SettingsRow
						key={request.id}
						title={request.name || request.email}
						description={`${request.name ? `${request.email}, ` : ""}asked ${format(new Date(request.createdAt), "MMM d")}`}
						control={
							<>
								<AppButton
									type="button"
									variant="secondary"
									className="[@media(pointer:coarse)]:h-10"
									disabled={decide.isPending}
									onClick={() =>
										decide.mutate({
											requestId: request.id,
											decision: "decline",
										})
									}
								>
									Decline
								</AppButton>
								<AppButton
									type="button"
									variant="dark"
									className="[@media(pointer:coarse)]:h-10"
									disabled={decide.isPending}
									onClick={() =>
										decide.mutate({
											requestId: request.id,
											decision: "approve",
										})
									}
								>
									Approve
								</AppButton>
							</>
						}
					/>
				))}
			</SettingsCard>
		</SettingsSection>
	);
}
