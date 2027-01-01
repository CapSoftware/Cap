import { getCurrentUser } from "@cap/database/auth/session";
import type { Metadata } from "next";
import { requirePersonalFolder } from "@/actions/folders/require-personal-folder";
import {
	loomImportDestinationFromSearchParams,
	personalImportDestination,
} from "@/lib/loom-import-destination";
import { ImportFilePage } from "./ImportFilePage";

export const metadata: Metadata = {
	title: "Upload File — Cap",
};

export default async function Page({
	searchParams,
}: {
	searchParams: Promise<Record<string, string | string[] | undefined>>;
}) {
	const { folderId } = personalImportDestination(
		loomImportDestinationFromSearchParams(await searchParams),
	);
	const user = folderId ? await getCurrentUser() : null;
	// The upload only goes into a personal folder of the active workspace;
	// any other folder uploads to My Caps, as it did before.
	const uploadable =
		folderId && user?.activeOrganizationId
			? await requirePersonalFolder(
					user.id,
					user.activeOrganizationId,
					folderId,
				).then(
					() => true,
					() => false,
				)
			: false;
	return <ImportFilePage folderId={uploadable ? folderId : undefined} />;
}
