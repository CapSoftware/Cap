"use client";

import { Button } from "@cap/ui";
import type { Folder, Space } from "@cap/web-domain";
import { faPlus } from "@fortawesome/free-solid-svg-icons/faPlus";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { addVideosToFolder } from "@/actions/folders/add-videos";
import { getFolderVideoIds } from "@/actions/folders/get-folder-videos";
import { removeVideosFromFolder } from "@/actions/folders/remove-videos";
import { getUserVideos } from "@/actions/spaces/get-user-videos";
import { FontAwesomeIcon } from "@/components/FontAwesomeIcon";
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
			<Button
				variant="blue"
				size="sm"
				className="gap-2 px-4 h-9"
				onClick={() => setOpen(true)}
			>
				<FontAwesomeIcon className="size-3" icon={faPlus} />
				Add videos
			</Button>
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
				videosSourceId={spaceId}
				getVideos={() => getUserVideos(spaceId)}
				getEntityVideoIds={() => getFolderVideoIds(folderId, spaceId)}
			/>
		</>
	);
}
