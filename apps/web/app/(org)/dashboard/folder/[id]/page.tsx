import { getCurrentUser } from "@cap/database/auth/session";
import { serverEnv } from "@cap/env";
import { makeCurrentUserLayer } from "@cap/web-backend";
import { Folder } from "@cap/web-domain";
import { Effect } from "effect";
import { notFound } from "next/navigation";
import { canViewFolder } from "@/actions/folders/folder-access";
import {
	getChildFolders,
	getFolderBreadcrumb,
	getFolderById,
	getVideosByFolderId,
} from "@/lib/folder";
import { isOrganizationOwnerPro } from "@/lib/org-pro";
import { runPromise } from "@/lib/server";

import { CollectionShareControl } from "../../_components/CollectionShareControl";
import { UploadCapButton } from "../../caps/components";
import { FoldersSection } from "../../caps/components/FoldersSection";
import { WebRecorderDialog } from "../../caps/components/web-recorder-dialog/web-recorder-dialog";
import { NewSubfolderButton } from "./components";
import { FolderTopBarPath } from "./components/FolderTopBarPath";
import FolderVideosSection from "./components/FolderVideosSection";

const FolderPage = async (props: PageProps<"/dashboard/folder/[id]">) => {
	const params = await props.params;
	const folderId = Folder.FolderId.make(params.id);

	const user = await getCurrentUser();
	if (!user || !user.activeOrganizationId) return notFound();

	const folder = await getFolderById(folderId).pipe(
		Effect.provide(makeCurrentUserLayer(user)),
		Effect.catchAllCause(() => Effect.succeed(null)),
		runPromise,
	);

	if (!folder || !(await canViewFolder(user.id, folder))) return notFound();

	return Effect.gen(function* () {
		const [childFolders, breadcrumb, videosData, share] = yield* Effect.all(
			[
				getChildFolders(folderId, { variant: "user" }),
				getFolderBreadcrumb(folderId),
				getVideosByFolderId(folderId, {
					variant: "user",
				}),
				Effect.gen(function* () {
					// Mirrors FoldersPolicy.canEdit for personal folders: only the
					// creator may manage sharing; the Pro gate uses the folder's own
					// organization, which is what the server enforces on writes.
					const canManage =
						folder.spaceId === null && folder.createdById === user.id;
					const ownerIsPro = canManage
						? yield* Effect.promise(() =>
								isOrganizationOwnerPro(folder.organizationId),
							)
						: false;
					return { folder, canManage, ownerIsPro };
				}),
			],
			{ concurrency: "unbounded" },
		);

		return (
			<div>
				<FolderTopBarPath breadcrumb={breadcrumb} />
				<div className="flex overflow-x-auto gap-2 items-center py-1 px-5 -mx-5 -mt-1 mb-5 hide-scroll [scrollbar-width:none] sm:overflow-visible sm:flex-wrap sm:p-0 sm:m-0 sm:mb-6 [&>*]:shrink-0">
					<WebRecorderDialog folderId={folderId} />
					<UploadCapButton size="sm" />
					<NewSubfolderButton parentFolderId={folderId} />
					<div className="flex gap-2 items-center ml-auto">
						<CollectionShareControl
							kind="folder"
							collectionId={folderId}
							isPublic={share.folder.public}
							canManage={share.canManage}
							isPro={share.ownerIsPro}
							settings={
								share.canManage
									? (share.folder.settings?.publicPage ?? null)
									: null
							}
						/>
					</div>
				</div>

				<FoldersSection
					title="Subfolders"
					scope="personal"
					folders={childFolders.map((folder) => ({
						id: folder.id,
						name: folder.name,
						color: folder.color,
						public: folder.public,
						parentId: folder.parentId,
						videoCount: folder.videoCount,
						createdAt: folder.createdAt,
					}))}
					canMove={share.canManage}
					moveRootLabel="My Caps"
				/>

				<FolderVideosSection
					initialVideos={videosData}
					location={{ type: "personal" }}
					rootLabel="My Caps"
					currentFolderId={folderId}
					canMove={share.canManage}
					allowBulkDelete
					analyticsEnabled={Boolean(
						serverEnv().TINYBIRD_TOKEN && serverEnv().TINYBIRD_HOST,
					)}
				/>
			</div>
		);
	}).pipe(Effect.provide(makeCurrentUserLayer(user)), runPromise);
};

export default FolderPage;
