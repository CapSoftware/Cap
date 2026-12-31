import { db } from "@cap/database";
import {
	developerCreditAccounts,
	developerTranscripts,
} from "@cap/database/schema";
import { and, eq, isNull } from "drizzle-orm";
import { debitDeveloperUsage } from "@/lib/developer-credits";
import {
	transcriptionBilledSeconds,
	transcriptionMicroCredits,
} from "@/lib/developer-pricing";
import { TRANSCRIPT_FULL_HOLD_MICRO_CREDITS } from "@/lib/developer-transcript-hold";
import {
	TRANSCRIPT_MIN_START_BALANCE_MICRO_CREDITS,
	type TranscriptErrorCode,
} from "@/lib/developer-transcripts";
import type { AutoTopUpTarget } from "@/lib/infra-auto-top-up";
import {
	availableBalance,
	heldTranscriptMicroCredits,
} from "@/lib/infra-balance";
import { accountStanding, readStandingAccount } from "@/lib/infra-standing";

// Loaded on first use: the auto top-up module pulls in Stripe and the email
// templates, and this file ships in the step bundle every workflow loads.
const scheduleAutoTopUp = async (target: AutoTopUpTarget) =>
	(await import("@/lib/infra-auto-top-up")).scheduleAutoTopUp(target);

export const INSUFFICIENT_CREDITS_MESSAGE =
	"The credit balance could not cover this transcript. Nothing was charged.";

export type TranscriptReservation =
	| { state: "reserved"; reservedMicroCredits: number }
	| { state: "insufficient_credits" }
	| { state: "skipped" };

export type TranscriptHold =
	| { state: "held"; reservedMicroCredits: number }
	| {
			state: "contended" | "insufficient";
			neededMicroCredits: number;
			availableMicroCredits: number;
	  }
	| { state: "skipped" };

export type TranscriptSettlement =
	| { state: "complete"; chargedMicroCredits: number; alreadySettled: boolean }
	| { state: "insufficient_credits" }
	| { state: "skipped"; reason: "missing" | "deleted" | "not_processing" };

export type TranscriptStartRefusal = {
	code: "out_of_credit" | "insufficient_credits";
	message: string;
	shortfallMicroCredits: number;
};

export function getAvailableTranscriptBalance(appId: string) {
	return availableBalance(appId);
}

const dollarsUp = (microCredits: number) =>
	`$${(Math.ceil(Math.max(0, microCredits) / 1000) / 100).toFixed(2)}`;

export async function transcriptStartRefusal(
	appId: string,
	now: Date = new Date(),
): Promise<TranscriptStartRefusal | null> {
	const account = await readStandingAccount(appId);
	const available = account
		? account.balanceMicroCredits - account.heldMicroCredits
		: null;
	if (!account || available === null) {
		return {
			code: "insufficient_credits",
			message: "This app has no credit. Add credits to start a transcript.",
			shortfallMicroCredits: TRANSCRIPT_MIN_START_BALANCE_MICRO_CREDITS,
		};
	}

	const { standing, lastCharge } = await accountStanding(
		db(),
		{
			id: account.id,
			balanceMicroCredits: available,
			disputedAt: account.disputedAt,
		},
		now,
	);
	if (standing.state !== "active") {
		const shortfallMicroCredits =
			Math.max(
				lastCharge?.owedMicroCredits ?? 0,
				TRANSCRIPT_MIN_START_BALANCE_MICRO_CREDITS,
			) - available;
		return {
			code: "out_of_credit",
			message: `This app is out of credit, so new transcripts are blocked. Add at least ${dollarsUp(shortfallMicroCredits)} to start transcripts again.`,
			shortfallMicroCredits,
		};
	}

	if (available < TRANSCRIPT_MIN_START_BALANCE_MICRO_CREDITS) {
		const shortfallMicroCredits =
			TRANSCRIPT_MIN_START_BALANCE_MICRO_CREDITS - available;
		return {
			code: "insufficient_credits",
			message: `Starting a transcript needs ${dollarsUp(TRANSCRIPT_MIN_START_BALANCE_MICRO_CREDITS)} of available credit. Add at least ${dollarsUp(shortfallMicroCredits)}.`,
			shortfallMicroCredits,
		};
	}
	return null;
}

export async function hasMinimumTranscriptBalance(appId: string) {
	return (await transcriptStartRefusal(appId)) === null;
}

async function findTranscriptApp(transcriptId: string) {
	const [transcript] = await db()
		.select({
			appId: developerTranscripts.appId,
			test: developerTranscripts.test,
		})
		.from(developerTranscripts)
		.where(eq(developerTranscripts.id, transcriptId))
		.limit(1);
	return transcript ?? null;
}

export async function holdTranscriptCredits(input: {
	transcriptId: string;
	microCredits: number;
	releaseWhileWaiting?: boolean;
}): Promise<TranscriptHold> {
	const found = await findTranscriptApp(input.transcriptId);
	if (!found) return { state: "skipped" };
	// A test transcript is never charged, so nothing is held for it.
	if (found.test) return { state: "held", reservedMicroCredits: 0 };
	const { appId } = found;
	const needed = Math.max(0, Math.ceil(input.microCredits));

	const hold = await db().transaction<TranscriptHold>(async (tx) => {
		const [account] = await tx
			.select({
				balanceMicroCredits: developerCreditAccounts.balanceMicroCredits,
			})
			.from(developerCreditAccounts)
			.where(eq(developerCreditAccounts.appId, appId))
			.limit(1)
			.for("update");

		const [transcript] = await tx
			.select({
				status: developerTranscripts.status,
				deletedAt: developerTranscripts.deletedAt,
				reservedMicroCredits: developerTranscripts.reservedMicroCredits,
			})
			.from(developerTranscripts)
			.where(eq(developerTranscripts.id, input.transcriptId))
			.limit(1)
			.for("update");
		if (
			!transcript ||
			transcript.deletedAt ||
			transcript.status !== "processing"
		) {
			return { state: "skipped" };
		}

		const current = Number(transcript.reservedMicroCredits) || 0;
		if (current >= needed) {
			return { state: "held", reservedMicroCredits: current };
		}

		const heldByOthers = await heldTranscriptMicroCredits(
			tx,
			appId,
			input.transcriptId,
		);
		const available = (account?.balanceMicroCredits ?? 0) - heldByOthers;
		if (!account || available < needed) {
			const contended = Boolean(account) && heldByOthers > 0;
			if (contended && input.releaseWhileWaiting && current > 0) {
				await tx
					.update(developerTranscripts)
					.set({ reservedMicroCredits: 0 })
					.where(eq(developerTranscripts.id, input.transcriptId));
			}
			return {
				state: contended ? "contended" : "insufficient",
				neededMicroCredits: needed,
				availableMicroCredits: Math.max(0, available),
			};
		}

		await tx
			.update(developerTranscripts)
			.set({ reservedMicroCredits: needed })
			.where(eq(developerTranscripts.id, input.transcriptId));

		return { state: "held", reservedMicroCredits: needed };
	});
	if (hold.state !== "skipped") await scheduleAutoTopUp({ appId });
	return hold;
}

export async function reserveTranscriptCredits(input: {
	transcriptId: string;
	durationSeconds: number;
}): Promise<TranscriptReservation> {
	const found = await findTranscriptApp(input.transcriptId);
	if (!found) return { state: "skipped" };
	if (found.test) return reserveTestTranscript(input);
	const { appId } = found;
	const cost = Math.min(
		transcriptionMicroCredits(input.durationSeconds),
		TRANSCRIPT_FULL_HOLD_MICRO_CREDITS,
	);

	const outcome = await db().transaction<TranscriptReservation>(async (tx) => {
		const [account] = await tx
			.select({
				balanceMicroCredits: developerCreditAccounts.balanceMicroCredits,
			})
			.from(developerCreditAccounts)
			.where(eq(developerCreditAccounts.appId, appId))
			.limit(1)
			.for("update");
		if (!account) return { state: "insufficient_credits" };

		const [transcript] = await tx
			.select({
				status: developerTranscripts.status,
				deletedAt: developerTranscripts.deletedAt,
			})
			.from(developerTranscripts)
			.where(eq(developerTranscripts.id, input.transcriptId))
			.limit(1)
			.for("update");
		if (
			!transcript ||
			transcript.deletedAt ||
			transcript.status !== "processing"
		) {
			return { state: "skipped" };
		}

		const held = await heldTranscriptMicroCredits(
			tx,
			appId,
			input.transcriptId,
		);
		if (account.balanceMicroCredits - held < cost) {
			return { state: "insufficient_credits" };
		}

		await tx
			.update(developerTranscripts)
			.set({
				reservedMicroCredits: cost,
				durationSeconds: input.durationSeconds,
			})
			.where(eq(developerTranscripts.id, input.transcriptId));

		return { state: "reserved", reservedMicroCredits: cost };
	});
	if (outcome.state !== "skipped") await scheduleAutoTopUp({ appId });
	return outcome;
}

async function reserveTestTranscript(input: {
	transcriptId: string;
	durationSeconds: number;
}): Promise<TranscriptReservation> {
	const updated = await db()
		.update(developerTranscripts)
		.set({ reservedMicroCredits: 0, durationSeconds: input.durationSeconds })
		.where(
			and(
				eq(developerTranscripts.id, input.transcriptId),
				eq(developerTranscripts.test, true),
				eq(developerTranscripts.status, "processing"),
				isNull(developerTranscripts.deletedAt),
			),
		);
	return affectedRows(updated) > 0
		? { state: "reserved", reservedMicroCredits: 0 }
		: { state: "skipped" };
}

const affectedRows = (result: unknown) => {
	const header = Array.isArray(result) ? result[0] : result;
	return typeof header === "object" &&
		header !== null &&
		"affectedRows" in header &&
		typeof header.affectedRows === "number"
		? header.affectedRows
		: 0;
};

const measurableSeconds = (seconds: number | null | undefined) =>
	typeof seconds === "number" && Number.isFinite(seconds) && seconds > 0
		? seconds
		: null;

export async function settleTranscript(input: {
	transcriptId: string;
	durationSeconds: number;
	language: string | null;
	text: string;
	wordCount: number;
	resultKey: string;
}): Promise<TranscriptSettlement> {
	const found = await findTranscriptApp(input.transcriptId);
	if (!found) return { state: "skipped", reason: "missing" };
	const { appId, test } = found;

	const settled = await db().transaction<TranscriptSettlement>(async (tx) => {
		await tx
			.select({ id: developerCreditAccounts.id })
			.from(developerCreditAccounts)
			.where(eq(developerCreditAccounts.appId, appId))
			.limit(1)
			.for("update");

		const [transcript] = await tx
			.select({
				id: developerTranscripts.id,
				status: developerTranscripts.status,
				deletedAt: developerTranscripts.deletedAt,
				durationSeconds: developerTranscripts.durationSeconds,
				reservedMicroCredits: developerTranscripts.reservedMicroCredits,
			})
			.from(developerTranscripts)
			.where(eq(developerTranscripts.id, input.transcriptId))
			.limit(1)
			.for("update");

		if (!transcript) return { state: "skipped", reason: "missing" };
		const deleted = Boolean(transcript.deletedAt);
		if (transcript.status === "complete") {
			return {
				state: "complete",
				chargedMicroCredits: 0,
				alreadySettled: true,
			};
		}
		if (transcript.status !== "processing") {
			return {
				state: "skipped",
				reason: deleted ? "deleted" : "not_processing",
			};
		}

		const held = Number(transcript.reservedMicroCredits) || 0;
		const durationSeconds = deleted
			? (measurableSeconds(input.durationSeconds) ??
				measurableSeconds(transcript.durationSeconds))
			: input.durationSeconds;
		const cost =
			durationSeconds === null
				? held
				: transcriptionMicroCredits(durationSeconds);
		const charge = test ? 0 : held > 0 ? Math.min(cost, held) : cost;

		const debit =
			charge > 0
				? await debitDeveloperUsage(tx, {
						appId,
						microCredits: charge,
						type: "transcription",
						referenceId: transcript.id,
						referenceType: "developer_transcript",
						settlesTranscriptId: transcript.id,
						metadata:
							durationSeconds === null
								? { heldMicroCredits: held }
								: {
										durationSeconds,
										billedSeconds: transcriptionBilledSeconds(durationSeconds),
									},
					})
				: ({ state: "already_paid" } as const);

		if (debit.state === "no_account" || debit.state === "insufficient") {
			await tx
				.update(developerTranscripts)
				.set({
					status: "error",
					errorCode: "insufficient_credits" satisfies TranscriptErrorCode,
					errorMessage: INSUFFICIENT_CREDITS_MESSAGE,
					durationSeconds,
					reservedMicroCredits: 0,
					text: null,
					resultKey: null,
					completedAt: new Date(),
				})
				.where(eq(developerTranscripts.id, transcript.id));
			return { state: "insufficient_credits" };
		}

		await tx
			.update(developerTranscripts)
			.set({
				status: "complete",
				durationSeconds,
				language: deleted ? null : input.language,
				text: deleted ? null : input.text,
				wordCount: deleted ? null : input.wordCount,
				resultKey: deleted ? null : input.resultKey,
				reservedMicroCredits: 0,
				billedMicroCredits: charge,
				errorCode: null,
				errorMessage: null,
				completedAt: new Date(),
			})
			.where(eq(developerTranscripts.id, transcript.id));

		return {
			state: "complete",
			chargedMicroCredits:
				debit.state === "debited" ? debit.chargedMicroCredits : 0,
			alreadySettled: false,
		};
	});
	if (
		settled.state === "insufficient_credits" ||
		(settled.state === "complete" && settled.chargedMicroCredits > 0)
	) {
		await scheduleAutoTopUp({ appId });
	}
	return settled;
}
