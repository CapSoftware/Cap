import {
	backfillTranscriptSearchBatch,
	type TranscriptSearchBackfillBatch,
} from "@/lib/transcript-search-backfill";

async function backfillTranscriptSearchStep(
	cursor: string | null,
): Promise<TranscriptSearchBackfillBatch> {
	"use step";

	return backfillTranscriptSearchBatch(cursor);
}

export async function backfillTranscriptSearchWorkflow(input: {
	cursor?: string;
}) {
	"use workflow";

	const totals = { scanned: 0, indexed: 0, rekeyed: 0, missing: 0, failed: 0 };
	let cursor = input.cursor ?? null;

	do {
		const batch = await backfillTranscriptSearchStep(cursor);
		totals.scanned += batch.scanned;
		totals.indexed += batch.indexed;
		totals.rekeyed += batch.rekeyed;
		totals.missing += batch.missing;
		totals.failed += batch.failed;
		cursor = batch.nextCursor;
	} while (cursor);

	return totals;
}
