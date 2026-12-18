"use client";

import type { Folder, Space } from "@cap/web-domain";
import { FolderPlus } from "lucide-react";
import { useState } from "react";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { SubfolderDialog } from "./SubfolderDialog";

interface NewSubfolderButtonProps {
	parentFolderId: Folder.FolderId;
	spaceId?: Space.SpaceIdOrOrganisationId;
}

export const NewSubfolderButton = ({
	parentFolderId,
	spaceId,
}: NewSubfolderButtonProps) => {
	const [openDialog, setOpenDialog] = useState(false);

	return (
		<>
			<AppButton
				variant="secondary"
				onClick={() => setOpenDialog(true)}
				className="[@media(pointer:coarse)]:h-10"
			>
				<Icon icon={FolderPlus} size={16} className="text-fg-3" />
				New subfolder
			</AppButton>
			<SubfolderDialog
				open={openDialog}
				onOpenChange={setOpenDialog}
				parentFolderId={parentFolderId}
				spaceId={spaceId}
			/>
		</>
	);
};
