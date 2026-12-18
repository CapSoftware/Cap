import { Organisation } from "@cap/web-domain";
import { useMutation } from "@tanstack/react-query";
import { Globe, X } from "lucide-react";
import { useRouter } from "next/navigation";
import { useLayoutEffect, useState } from "react";
import { toast } from "sonner";
import { removeOrganizationDomain } from "@/actions/organization/remove-domain";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { Tooltip } from "@/components/Tooltip";
import { UpgradeModal } from "@/components/UpgradeModal";
import { domainRevision } from "@/lib/domain-revision";
import { ConfirmationDialog } from "../../../_components/ConfirmationDialog";
import { useDashboardContext } from "../../../Contexts";
import { SettingsRow, StatusChip } from "../_components/settings-ui";
import CustomDomainDialog from "./CustomDomainDialog/CustomDomainDialog";

export function CustomDomain() {
	const router = useRouter();
	const { activeOrganization, user } = useDashboardContext();
	const [showUpgradeModal, setShowUpgradeModal] = useState(false);
	const [showCustomDomainDialog, setShowCustomDomainDialog] = useState(false);
	const [removal, setRemoval] = useState<{
		host: string;
		revision: string | null;
	} | null>(null);
	const [setupVerified, setSetupVerified] = useState(false);
	const orgCustomDomain = activeOrganization?.organization.customDomain;
	const revision = domainRevision(activeOrganization?.organization.metadata);
	const removingHost = removal?.revision === revision ? removal.host : null;
	const isVerified = Boolean(
		orgCustomDomain && activeOrganization?.organization.domainVerified,
	);

	const removeDomainMutation = useMutation({
		mutationFn: ({
			organizationId,
			host,
			revision,
		}: {
			organizationId: string;
			host: string;
			revision: string | null;
		}) =>
			removeOrganizationDomain(
				Organisation.OrganisationId.make(organizationId),
				host,
				revision,
			),
	});

	const resetRemoval = removeDomainMutation.reset;
	useLayoutEffect(() => {
		if (removal && removingHost !== orgCustomDomain) {
			setRemoval(null);
			resetRemoval();
		}
	}, [orgCustomDomain, removal, removingHost, resetRemoval]);

	const handleRemoveDomain = () => {
		if (!user.isPro) {
			setShowUpgradeModal(true);
			return;
		}

		if (
			!activeOrganization?.organization.id ||
			!removingHost ||
			removingHost !== orgCustomDomain
		)
			return;
		removeDomainMutation.mutate(
			{
				organizationId: activeOrganization.organization.id,
				host: removingHost,
				revision,
			},
			{
				onSuccess: (result) => {
					setRemoval(null);
					if ("stale" in result)
						toast.error(
							"The domain changed. Review the current domain before removing it.",
						);
					else toast.success("Custom domain removed");
					router.refresh();
				},
				onError: () => {
					toast.error("Failed to remove domain");
					setRemoval(null);
				},
			},
		);
	};

	return (
		<>
			{showCustomDomainDialog && (
				<CustomDomainDialog
					isVerified={setupVerified}
					setIsVerified={setSetupVerified}
					open={showCustomDomainDialog}
					setShowUpgradeModal={(arg) => setShowUpgradeModal(arg)}
					onClose={() => setShowCustomDomainDialog(false)}
				/>
			)}
			<ConfirmationDialog
				open={!!removingHost && removingHost === orgCustomDomain}
				title="Remove custom domain"
				icon={<Icon icon={Globe} />}
				description={`Share links will stop using ${orgCustomDomain}.`}
				onConfirm={handleRemoveDomain}
				confirmLabel={removeDomainMutation.isPending ? "Removing…" : "Remove"}
				cancelLabel="Cancel"
				loading={removeDomainMutation.isPending}
				onCancel={() => setRemoval(null)}
			/>
			<SettingsRow
				title="Custom domain"
				meta={
					orgCustomDomain ? (
						isVerified ? (
							<StatusChip tone="positive">Verified</StatusChip>
						) : (
							<StatusChip tone="warning">Setup not complete</StatusChip>
						)
					) : null
				}
				description="Use your own domain for share links."
				control={
					<div className="flex gap-3 items-center w-full sm:w-auto">
						{orgCustomDomain ? (
							<div className="flex flex-1 gap-2 justify-between items-center pr-0.5 pl-3 min-w-0 h-9 rounded-lg border sm:flex-none sm:w-60 bg-app-sunken border-app-line [@media(pointer:coarse)]:h-10">
								<p className="truncate text-ui text-fg-1">{orgCustomDomain}</p>
								<Tooltip content="Remove custom domain">
									<button
										type="button"
										aria-label="Remove custom domain"
										onClick={(e) => {
											e.preventDefault();
											setRemoval({ host: orgCustomDomain, revision });
										}}
										className="flex justify-center items-center rounded-md transition-colors duration-150 hit shrink-0 size-8 text-fg-3 hover:bg-app-hover hover:text-fg-1 focus-ring"
									>
										<Icon icon={X} size={14} />
									</button>
								</Tooltip>
							</div>
						) : (
							<span className="text-ui text-fg-3">Not set up</span>
						)}
						{!isVerified && (
							<AppButton
								type="submit"
								className="min-w-fit [@media(pointer:coarse)]:h-10"
								variant="primary"
								onClick={(e) => {
									e.preventDefault();
									setSetupVerified(false);
									setShowCustomDomainDialog(true);
								}}
							>
								Set up
							</AppButton>
						)}
					</div>
				}
			/>

			{showUpgradeModal && (
				<UpgradeModal
					open={showUpgradeModal}
					onOpenChange={setShowUpgradeModal}
				/>
			)}
		</>
	);
}
