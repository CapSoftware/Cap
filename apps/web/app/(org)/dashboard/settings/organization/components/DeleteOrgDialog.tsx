import {
	Button,
	Dialog,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	Input,
} from "@cap/ui";
import { Effect } from "effect";
import { Trash2 } from "lucide-react";
import { signOut } from "next-auth/react";
import { useId, useState } from "react";
import { toast } from "sonner";
import { Icon } from "@/components/app-ui/icon";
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
				<DialogHeader
					icon={<Icon icon={Trash2} />}
					description="This deletes its memberships, invites, spaces, shared videos, analytics and Cap-hosted media. Files in your own storage stay where they are."
				>
					<DialogTitle>Delete organization?</DialogTitle>
				</DialogHeader>
				<form
					onSubmit={(e) => {
						e.preventDefault();
						if (canDelete) softDeleteOrg.mutate();
					}}
				>
					<div className="p-5 space-y-2">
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
						<Button
							type="button"
							variant="gray"
							disabled={softDeleteOrg.isPending}
							onClick={() => {
								setOrganizationName("");
								onOpenChange(false);
							}}
						>
							Cancel
						</Button>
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
