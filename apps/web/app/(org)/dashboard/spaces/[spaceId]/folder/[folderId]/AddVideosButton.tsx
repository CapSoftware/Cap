"use client";

import type { Folder, Space } from "@cap/web-domain";
import { Plus } from "lucide-react";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { addVideosToFolder } from "@/actions/folders/add-videos";
import { getFolderVideoIds } from "@/actions/folders/get-folder-videos";
import { removeVideosFromFolder } from "@/actions/folders/remove-videos";
import { getUserVideos } from "@/actions/spaces/get-user-videos";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import AddVideosDialogBase from "../../components/AddVideosDialogBase";

export default function AddVideosButton({
	folderId,
	folderName,
	spaceId,
}: {
	folderId: Folder.FolderId;
	folderName: string;
	spaceId: Space.SpaceIdOrOrganisationId;
}) {
	const [open, setOpen] = useState(false);
	const router = useRouter();

	return (
		<>
			<AppButton
				variant="primary"
				className="h-10 sm:h-9 sm:[@media(pointer:coarse)]:h-10"
				onClick={() => setOpen(true)}
			>
				<Icon icon={Plus} size={16} />
				Add videos
			</AppButton>
			<AddVideosDialogBase
				open={open}
				onClose={() => setOpen(false)}
				entityId={folderId}
				entityName={folderName}
				onVideosAdded={() => {
					router.refresh();
				}}
				addVideos={(folderIdArg, videoIds) =>
					addVideosToFolder(folderIdArg, videoIds, spaceId)
				}
				removeVideos={(folderIdArg, videoIds) =>
					removeVideosFromFolder(folderIdArg, videoIds, spaceId)
				}
				getVideos={() => getUserVideos(spaceId)}
				getEntityVideoIds={() => getFolderVideoIds(folderId, spaceId)}
			/>
		</>
	);
}
