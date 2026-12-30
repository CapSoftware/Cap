import type { Metadata } from "next";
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
	const destination = personalImportDestination(
		loomImportDestinationFromSearchParams(await searchParams),
	);
	return <ImportFilePage folderId={destination.folderId} />;
}
