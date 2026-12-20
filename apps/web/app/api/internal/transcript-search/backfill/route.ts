import { timingSafeEqual } from "node:crypto";
import { NextResponse } from "next/server";
import { start } from "workflow/api";
import { backfillTranscriptSearchWorkflow } from "@/workflows/backfill-transcript-search";

export const dynamic = "force-dynamic";

export async function POST(request: Request) {
	const cronSecret = process.env.CRON_SECRET;
	if (!cronSecret) {
		return NextResponse.json(
			{ error: "Server misconfiguration" },
			{ status: 500 },
		);
	}

	const authHeader = request.headers.get("authorization");
	const expected = `Bearer ${cronSecret}`;
	if (
		!authHeader ||
		authHeader.length !== expected.length ||
		!timingSafeEqual(Buffer.from(authHeader), Buffer.from(expected))
	) {
		return NextResponse.json({ error: "Unauthorized" }, { status: 401 });
	}

	const cursor = new URL(request.url).searchParams.get("cursor");
	const run = await start(backfillTranscriptSearchWorkflow, [
		cursor ? { cursor } : {},
	]);

	return NextResponse.json({ success: true, runId: run.runId });
}
