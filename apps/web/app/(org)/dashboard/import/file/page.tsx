import type { Metadata } from "next";
import {
	loomImportDestinationFromSearchParams,
	loomImportPageHref,
} from "@/lib/loom-import-destination";
import { ImportFilePage } from "./ImportFilePage";

export const metadata: Metadata = {
	title: "Upload a file | Cap",
};

export default async function Page({
	searchParams,
}: {
	searchParams: Promise<Record<string, string | string[] | undefined>>;
}) {
	const destination = loomImportDestinationFromSearchParams(await searchParams);
	return (
		<ImportFilePage
			key={loomImportPageHref(destination)}
			destination={destination}
		/>
	);
}
