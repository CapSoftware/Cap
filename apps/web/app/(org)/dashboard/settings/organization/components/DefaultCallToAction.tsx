"use client";

import dynamic from "next/dynamic";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { AppButton } from "@/components/app-ui/button";
import { playerColorFromOrganizationMetadata } from "@/lib/player-brand";
import {
	callToActionDestinationLabel,
	parseWorkspaceCallToAction,
	readableTextColor,
} from "@/lib/share-call-to-action";
import { useDashboardContext } from "../../../Contexts";
import {
	ProChip,
	SettingsCard,
	SettingsRow,
	SettingsSection,
} from "../_components/settings-ui";

const CallToActionDialog = dynamic(
	() =>
		import(
			"@/app/s/[videoId]/_components/call-to-action/CallToActionDialog"
		).then((m) => m.CallToActionDialog),
	{ ssr: false },
);

export function DefaultCallToAction() {
	const router = useRouter();
	const {
		activeOrganization,
		organizationSettings,
		user,
		setUpgradeModalOpen,
	} = useDashboardContext();
	const [dialogMounted, setDialogMounted] = useState(false);
	const [dialogOpen, setDialogOpen] = useState(false);

	const organizationId = activeOrganization?.organization.id;
	if (!organizationId) return null;

	const workspace = parseWorkspaceCallToAction(organizationSettings);
	const callToAction = workspace?.callToAction ?? null;

	const openEditor = () => {
		if (!user.isPro && !callToAction) {
			setUpgradeModalOpen(true);
			return;
		}
		setDialogMounted(true);
		setDialogOpen(true);
	};

	const coverage = workspace ? (
		workspace.includeExisting ? (
			"Shown on every video that doesn't have its own."
		) : (
			<>
				Shown on videos made since{" "}
				<time dateTime={workspace.enabledAt} suppressHydrationWarning>
					{new Date(workspace.enabledAt).toLocaleDateString(undefined, {
						day: "numeric",
						month: "short",
						year: "numeric",
					})}
				</time>
				.
			</>
		)
	) : null;

	return (
		<SettingsSection title="Call to action">
			<SettingsCard>
				<SettingsRow
					title="Default call to action"
					meta={user.isPro ? null : <ProChip />}
					description={
						callToAction ? (
							<>
								Links to {callToActionDestinationLabel(callToAction.url)}.{" "}
								{coverage}
							</>
						) : (
							"Adds a button to new caps in this organization. Owners can change it per cap."
						)
					}
					control={
						callToAction ? (
							<>
								<span
									className="inline-flex items-center px-3 h-8 max-w-48 font-semibold rounded-full truncate text-ui"
									style={{
										background: callToAction.color,
										color: readableTextColor(callToAction.color),
									}}
								>
									<span className="truncate">{callToAction.label}</span>
								</span>
								<AppButton onClick={openEditor}>Edit</AppButton>
							</>
						) : (
							<AppButton onClick={openEditor}>Set up</AppButton>
						)
					}
				/>
			</SettingsCard>
			{dialogMounted && (
				<CallToActionDialog
					open={dialogOpen}
					onOpenChange={setDialogOpen}
					target={{
						kind: "workspace",
						organizationId,
						includeExisting: workspace?.includeExisting ?? false,
					}}
					callToAction={callToAction}
					onSaved={() => router.refresh()}
					onUpgradeRequest={() => setUpgradeModalOpen(true)}
					brandColor={playerColorFromOrganizationMetadata(
						activeOrganization?.organization.metadata,
					)}
				/>
			)}
		</SettingsSection>
	);
}
