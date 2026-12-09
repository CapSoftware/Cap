import {
	Button,
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	Input,
} from "@cap/ui";
import { Effect } from "effect";
import { signOut } from "next-auth/react";
import { useId, useState } from "react";
import { toast } from "sonner";
import { AppButton } from "@/components/app-ui/button";
import { useEffectMutation, useRpcClient } from "@/lib/EffectRuntime";
import { useDashboardContext } from "../../../Contexts";

interface DeleteOrgDialogProps {
	open: boolean;
	onOpenChange: (open: boolean) => void;
}

const DeleteOrgDialog = ({ open, onOpenChange }: DeleteOrgDialogProps) => {
	const { activeOrganization } = useDashboardContext();
	const [organizationName, setOrganizationName] = useState("");
	const rpc = useRpcClient();
	const inputId = useId();
	const organizationNameToConfirm = activeOrganization?.organization.name ?? "";
	const softDeleteOrg = useEffectMutation({
		mutationFn: Effect.fn(function* () {
			if (!activeOrganization) return;
			yield* rpc.OrganisationSoftDelete({
				id: activeOrganization.organization.id,
			});
		}),
		onSuccess: () => {
			toast.success("Organization deleted");
			onOpenChange(false);
			void signOut({ callbackUrl: "/" });
		},
		onError: (error) => {
			console.error(error);
			toast.error("Couldn't delete the organization. Try again.");
		},
	});

	const canDelete =
		organizationNameToConfirm.length > 0 &&
		organizationName.trim() === organizationNameToConfirm &&
		!softDeleteOrg.isPending;

	return (
		<Dialog
			open={open}
			onOpenChange={(next) => {
				if (softDeleteOrg.isPending) return;
				if (!next) setOrganizationName("");
				onOpenChange(next);
			}}
		>
			<DialogContent>
				<DialogHeader>
					<DialogTitle className="[overflow-wrap:anywhere]">
						Delete {organizationNameToConfirm || "organization"}?
					</DialogTitle>
				</DialogHeader>
				<DialogDescription className="flex flex-col gap-2 pb-0 text-body text-fg-2 text-pretty">
					<span>
						This permanently deletes all videos in this organization, including
						private ones, along with its spaces, invites, analytics and
						Cap-hosted media. Files in your own storage stay there.
					</span>
					<span>
						Members lose access but keep their Cap accounts. You’ll be signed
						out on all your devices.
					</span>
				</DialogDescription>
				<form
					onSubmit={(e) => {
						e.preventDefault();
						if (canDelete) softDeleteOrg.mutate();
					}}
				>
					<div className="p-5 space-y-1.5">
						<label htmlFor={inputId} className="block text-ui text-fg-2">
							Type{" "}
							<span className="font-medium break-all text-fg-1">
								{organizationNameToConfirm}
							</span>{" "}
							to confirm
						</label>
						<Input
							id={inputId}
							value={organizationName}
							onChange={(e) => setOrganizationName(e.target.value)}
							autoComplete="off"
							spellCheck={false}
						/>
					</div>
					<DialogFooter>
						<AppButton
							type="button"
							variant="secondary"
							className="[@media(pointer:coarse)]:h-10"
							disabled={softDeleteOrg.isPending}
							onClick={() => {
								setOrganizationName("");
								onOpenChange(false);
							}}
						>
							Cancel
						</AppButton>
						<Button
							type="submit"
							variant="destructive"
							spinner={softDeleteOrg.isPending}
							spinnerColor="currentColor"
							spinnerBorderColor="rgba(128,128,128,0.25)"
							disabled={!canDelete}
						>
							{softDeleteOrg.isPending ? "Deleting…" : "Delete organization"}
						</Button>
					</DialogFooter>
				</form>
			</DialogContent>
		</Dialog>
	);
};

export default DeleteOrgDialog;
