import { timingSafeEqual } from "node:crypto";
import { NextResponse } from "next/server";
import { sendPauseReminders } from "@/lib/pause-reminders";

export const dynamic = "force-dynamic";
export const maxDuration = 120;

export async function GET(request: Request) {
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

	try {
		return NextResponse.json(await sendPauseReminders());
	} catch (error) {
		console.error("[pause-reminders] Run failed", error);
		return NextResponse.json({ error: "Run failed" }, { status: 500 });
	}
}
