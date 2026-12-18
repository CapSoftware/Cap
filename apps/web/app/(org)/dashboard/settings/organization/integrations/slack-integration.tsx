"use client";

import { Button } from "@cap/ui";
import type { Organisation } from "@cap/web-domain";
import { MessageSquare, Unplug } from "lucide-react";
import { useRouter } from "next/navigation";
import { useEffect, useState, useTransition } from "react";
import { toast } from "sonner";
import { disconnectOrganizationSlack } from "@/actions/organization/slack";
import { ConfirmationDialog } from "@/app/(org)/dashboard/_components/ConfirmationDialog";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { getClientErrorMessage } from "@/lib/client-error-message";
import {
	SettingsCard,
	SettingsRow,
	SettingsSection,
	StatusChip,
} from "../_components/settings-ui";

type SlackInstallation = {
	id: string;
	teamId: string;
	teamName: string;
};

const resultMessages: Record<
	string,
	{ type: "success" | "error"; message: string }
> = {
	connected: {
		type: "success",
		message: "Slack workspace connected",
	},
	cancelled: {
		type: "error",
		message: "Slack connection was cancelled",
	},
	failed: {
		type: "error",
		message: "Slack connection failed",
	},
	forbidden: {
		type: "error",
		message: "Only organization admins can connect Slack",
	},
	invalid: {
		type: "error",
		message: "Slack connection expired or was invalid",
	},
	"not-configured": {
		type: "error",
		message: "Slack is not configured on this Cap deployment",
	},
};

export function SlackIntegration({
	organizationId,
	configured,
	installations,
	result,
}: {
	organizationId: Organisation.OrganisationId;
	configured: boolean;
	installations: SlackInstallation[];
	result?: string;
}) {
	const router = useRouter();
	const [isPending, startTransition] = useTransition();
	const connected = configured && installations.length > 0;

	useEffect(() => {
		if (!result) return;
		const notification = resultMessages[result];
		if (notification?.type === "success") {
			toast.success(notification.message);
		} else if (notification) {
			toast.error(notification.message);
		}
		router.replace("/dashboard/settings/organization/integrations");
	}, [result, router]);

	const [pendingDisconnect, setPendingDisconnect] =
		useState<SlackInstallation | null>(null);

	const disconnect = (installation: SlackInstallation) => {
		startTransition(async () => {
			try {
				await disconnectOrganizationSlack({
					organizationId,
					installationId: installation.id,
				});
				toast.success(`${installation.teamName} disconnected`);
				setPendingDisconnect(null);
				router.refresh();
			} catch (error) {
				toast.error(
					getClientErrorMessage(error, "Couldn't disconnect Slack. Try again."),
				);
			}
		});
	};

	return (
		<SettingsSection title="Slack">
			<ConfirmationDialog
				open={pendingDisconnect !== null}
				icon={<Icon icon={Unplug} />}
				title={
					pendingDisconnect
						? `Disconnect ${pendingDisconnect.teamName}?`
						: "Disconnect workspace?"
				}
				description="Cap links in this workspace stop playing inline. You can connect it again later."
				confirmLabel={isPending ? "Disconnecting…" : "Disconnect"}
				confirmVariant="destructive"
				cancelLabel="Cancel"
				loading={isPending}
				onConfirm={() => {
					if (pendingDisconnect) disconnect(pendingDisconnect);
				}}
				onCancel={() => {
					if (!isPending) setPendingDisconnect(null);
				}}
			/>
			<SettingsCard>
				<SettingsRow
					icon={<Icon icon={MessageSquare} className="text-fg-2" />}
					title="Slack"
					meta={
						<StatusChip tone={connected ? "positive" : "neutral"}>
							{connected
								? "Connected"
								: configured
									? "Not connected"
									: "Not configured"}
						</StatusChip>
					}
					description="Play public caps right inside Slack."
				/>
				{installations.map((installation) => (
					<div
						key={installation.id}
						className="flex flex-col gap-3 px-4 py-3 sm:flex-row sm:items-center sm:justify-between sm:px-5"
					>
						<div className="min-w-0">
							<p className="font-medium truncate text-ui text-fg-1">
								{installation.teamName}
							</p>
							<p className="truncate text-caption text-fg-2">
								{installation.teamId}
							</p>
						</div>
						<AppButton
							variant="secondary"
							className="self-start shrink-0 text-app-danger-text border-app-danger-line hover:bg-app-danger-soft sm:self-auto [@media(pointer:coarse)]:h-10"
							disabled={isPending}
							onClick={() => setPendingDisconnect(installation)}
						>
							Disconnect
						</AppButton>
					</div>
				))}
				<div className="flex flex-col gap-3 px-4 py-4 sm:flex-row sm:items-center sm:justify-between sm:px-5">
					<p className="flex-1 min-w-0 text-ui text-fg-2 text-pretty">
						{configured
							? "Install Cap in each Slack workspace where links should open as inline players."
							: "Add the Slack app credentials and database encryption key to this deployment before connecting a workspace."}
					</p>
					{configured ? (
						<Button
							href="/api/integrations/slack/install"
							variant={connected ? "secondary" : "primary"}
							className="self-start shrink-0 sm:self-auto"
						>
							{installations.length > 0
								? "Connect another workspace"
								: "Connect Slack"}
						</Button>
					) : (
						<Button
							variant="secondary"
							className="self-start shrink-0 sm:self-auto"
							disabled
						>
							Connect Slack
						</Button>
					)}
				</div>
			</SettingsCard>
		</SettingsSection>
	);
}
