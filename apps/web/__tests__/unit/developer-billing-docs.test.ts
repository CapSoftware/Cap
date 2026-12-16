import fs from "node:fs";
import path from "node:path";
import { compileMDX } from "next-mdx-remote/rsc";
import { describe, expect, it, vi } from "vitest";

vi.mock("@cap/database", () => ({ db: () => ({}) }));
vi.mock("@cap/database/helpers", () => ({
	nanoId: () => "id",
	nanoIdLength: 15,
}));
vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: "true" },
	serverEnv: () => ({ WEB_URL: "https://cap.so" }),
}));
vi.mock("@cap/utils", () => ({ stripe: () => ({}) }));
vi.mock("@cap/database/emails/config", () => ({ sendEmail: vi.fn() }));
vi.mock("@cap/database/emails/infra-out-of-credit", () => ({
	InfraOutOfCredit: () => null,
}));
vi.mock("@cap/database/emails/infra-top-up-failed", () => ({
	InfraTopUpFailed: () => null,
}));
vi.mock("@/lib/developer-credits-product", () => ({
	developerCreditsProductId: () => "prod_test",
}));

import { developerOpenApiSpec } from "@/lib/developer-openapi";
import {
	dailyStorageMicroCredits,
	emptyStorageMinutes,
	firstMonthStorageMicroCredits,
	MICRO_CREDITS_PER_DOLLAR,
	monthlyStorageMicroCredits,
	SPEECH_DOLLARS_PER_HOUR,
	SPEECH_MICRO_CREDITS_PER_HOUR,
	STORAGE_BILLING_DAYS_PER_MONTH,
	transcriptionBilledSeconds,
	transcriptionMicroCredits,
	UPLOAD_ADMISSION_DAYS,
	uploadAdmissionMicroCredits,
} from "@/lib/developer-pricing";
import {
	TRANSCRIPT_FULL_HOLD_MICRO_CREDITS,
	transcriptHoldForSourceBytes,
} from "@/lib/developer-transcript-hold";
import { TRANSCRIPT_MIN_START_BALANCE_MICRO_CREDITS } from "@/lib/developer-transcripts";
import {
	AUTO_TOP_UP_DAILY_LIMIT,
	AUTO_TOP_UP_MAX_AMOUNT_CENTS,
	AUTO_TOP_UP_MAX_THRESHOLD_MICRO_CREDITS,
	AUTO_TOP_UP_MIN_AMOUNT_CENTS,
	AUTO_TOP_UP_MIN_THRESHOLD_MICRO_CREDITS,
	AUTO_TOP_UP_OWNER_DAILY_LIMIT_CENTS,
} from "@/lib/infra-auto-top-up";
import { LEDGER_PAGE_SIZE } from "@/lib/infra-ledger";
import {
	INFRA_DELIVERY_BILLED_FROM_TEXT,
	INFRA_DELIVERY_DOLLARS_PER_1000_MINUTES,
	INFRA_DELIVERY_PRICE_TEXT,
	INFRA_RESOLUTION_TIERS,
	INFRA_STORAGE_DOLLARS_PER_1000_MINUTES_PER_MONTH,
	INFRA_TIER_MAX_PIXELS,
	type InfraResolutionTier,
} from "@/lib/infra-pricing";
import { PRO_MONTHLY_CREDIT_DOLLARS } from "@/lib/infra-pro-credit";
import {
	DELIVERY_DAY_REFERENCE_TYPE,
	DELIVERY_DAY_TRANSACTION_TYPE,
	INFRA_GRACE_DAYS,
	uploadAdmission,
	uploadAdmissionError,
} from "@/lib/infra-standing";
import { TOP_UP_MAX_CENTS, TOP_UP_MIN_CENTS } from "@/lib/infra-top-up";
import {
	creditDollars,
	formatCharge,
	formatCredits,
	formatNeed,
	signedCreditDollars,
} from "@/lib/infra-usage";
import { extractHeadings, getDocBySlug } from "@/utils/docs";
import { docsConfig } from "../../app/(docs)/docs/docs-config";

const billing = getDocBySlug("api/billing")?.content ?? "";
const rest = getDocBySlug("api/rest-api")?.content ?? "";
const getStarted = getDocBySlug("api/get-started")?.content ?? "";

const POLICY_SENTENCES = [
	"Stripe emails a receipt for every payment, a purchase or an auto top-up, to the email on your Cap account.",
	"A purchase also comes with a paid invoice, which shows any tax ID you add at checkout.",
	"Stripe's checkout has no US tax ID type, so a US business adds its EIN with \"Add your EIN\" on the console's Billing page before it pays, and the EIN is then on the invoice.",
	"Credit does not expire.",
	"If a payment is refunded or disputed, the credit it bought is taken back, and a partial refund takes back the same share of it.",
];

const DELIVERY_SENTENCE =
	"**Delivery.** `delivery` is the minutes of video delivered to your viewers in the same calendar month as `speech`, in total and for each rendition tier, and it is `null` until delivery has been measured for the app. Delivered minutes are the media seconds in the video bytes we actually send, counting part of a segment in proportion; transfers the viewer abandons part-way aren't counted. For HLS it counts the exact seconds of the segments served, from each segment's EXTINF duration and EXT-X-BYTERANGE range. For MP4 downloads it counts the bytes served divided by the file's average bytes per second. Playlists, posters, `HEAD` requests, responses other than `200` or `206` and empty responses are never counted. A day's figures become final once all of its delivery logs are in, normally in the first update after 02:00 UTC two days later, and `finalThrough` is the latest final day in the period, so today and yesterday may still change.";

const DELIVERY_EXAMPLE =
	/"delivery": \{[\s\S]*?"finalThrough": "\d{4}-\d{2}-\d{2}"\n {4}\},/;

const wholeDollars = (cents: number) =>
	`$${(cents / 100).toLocaleString("en-US")}`;

const jsonAfter = (doc: string, heading: string) => {
	const section = doc.slice(doc.indexOf(heading));
	const block = /```json\n([\s\S]*?)\n```/.exec(section)?.[1];
	if (!block) throw new Error(`No JSON example after ${heading}`);
	return JSON.parse(block);
};

const tableRows = (doc: string, heading: string) => {
	const section = doc.slice(doc.indexOf(heading));
	const lines = section.split("\n");
	const start = lines.findIndex((line) => line.startsWith("|"));
	const rows: string[][] = [];
	for (const line of lines.slice(start)) {
		if (!line.startsWith("|")) break;
		rows.push(
			line
				.slice(1, -1)
				.split("|")
				.map((cell) => cell.trim()),
		);
	}
	return rows.slice(2);
};

describe("the Billing page", () => {
	it("is in the sidebar beside the REST API and linked from it", () => {
		const group = docsConfig.sidebar.find(
			(section) => section.title === "API & Developers",
		);
		expect(group?.items.map((item) => item.slug)).toEqual([
			"api/get-started",
			"api/agent-quickstart",
			"api/rest-api",
			"api/billing",
			"api/webhooks",
		]);
		expect(rest).toContain("](/docs/api/billing)");
		expect(billing).toContain("](/docs/api/rest-api)");
	});

	it("compiles as MDX and links only to headings that exist", async () => {
		const doc = getDocBySlug("api/billing");
		expect(doc?.metadata.title).toBe("Billing");
		expect(doc?.metadata.summary).toBeTruthy();
		await expect(
			compileMDX({ source: billing, components: {} }),
		).resolves.toBeDefined();
		await expect(
			compileMDX({ source: rest, components: {} }),
		).resolves.toBeDefined();

		const slugsOf = (source: string) =>
			extractHeadings(source.replace(/^####\s/gm, "### ")).map((h) => h.slug);
		const anchors = new Map([
			["/docs/api/rest-api", slugsOf(rest)],
			["/docs/api/billing", slugsOf(billing)],
		]);
		const links = [
			...billing.matchAll(/\]\((\/docs\/api\/rest-api)#([\w-]+)\)/g),
			...rest.matchAll(/\]\((\/docs\/api\/billing)#([\w-]+)\)/g),
			...rest.matchAll(/\]\((\/docs\/api\/rest-api)#(list-[\w-]+)\)/g),
		];
		expect(links.length).toBeGreaterThan(0);
		for (const [, page, anchor] of links) {
			expect(anchors.get(page ?? ""), `${page}#${anchor}`).toContain(anchor);
		}
	});

	it("quotes the storage and speech rates the pricing module charges", () => {
		const names: Record<InfraResolutionTier, string> = {
			"1080p": "Storage, up to 1080p",
			"1440p": "Storage, 1440p",
			"2160p": "Storage, 4K (2160p)",
		};
		for (const tier of INFRA_RESOLUTION_TIERS) {
			const price = `$${INFRA_STORAGE_DOLLARS_PER_1000_MINUTES_PER_MONTH[tier].toFixed(2)}`;
			expect(billing).toContain(
				`| ${names[tier]} | ${price} per 1,000 minutes per month | First month when the video is ready, then once a day after it |`,
			);
			expect(rest).toContain(`| ${price} |`);
		}
		expect(billing).toContain(
			`| Speech to text | $${SPEECH_DOLLARS_PER_HOUR.toFixed(2)} per audio hour | When a transcript completes |`,
		);
		expect(billing).toContain(
			`| Delivery | ${INFRA_DELIVERY_PRICE_TEXT} | Once a day, when the day is final |`,
		);
		expect(billing).toContain(
			`which is ${SPEECH_MICRO_CREDITS_PER_HOUR.toLocaleString("en-US")} micro-credits`,
		);
		expect(billing).toContain(
			`${MICRO_CREDITS_PER_DOLLAR.toLocaleString("en-US")} micro-credits are one dollar`,
		);
		expect(billing).toContain(
			`| \`1080p\` | up to ${INFRA_TIER_MAX_PIXELS["1080p"].toLocaleString("en-US")} |`,
		);
		expect(billing).toContain(
			`| \`1440p\` | up to ${INFRA_TIER_MAX_PIXELS["1440p"].toLocaleString("en-US")} |`,
		);
	});

	it("works every storage example out from the pricing functions", () => {
		const tiers: Record<string, InfraResolutionTier> = {
			"1080p": "1080p",
			"1440p": "1440p",
			"4K": "2160p",
		};
		const rows = tableRows(billing, "### The daily charge");
		expect(rows).toHaveLength(3);
		for (const [stored, perMonth, perDay, needed] of rows) {
			const match = /^([\d,]+) minutes at (\S+)$/.exec(stored ?? "");
			expect(match, stored).not.toBeNull();
			const tier = tiers[match?.[2] ?? ""];
			expect(tier, stored).toBeDefined();
			if (!tier) continue;
			const minutes = {
				...emptyStorageMinutes(),
				[tier]: Number(match?.[1]?.replaceAll(",", "")),
			};
			const monthly = monthlyStorageMicroCredits(minutes);

			expect(perMonth).toBe(formatCharge(monthly));
			expect(perDay).toBe(formatCharge(dailyStorageMicroCredits(minutes)));
			expect(needed).toBe(formatNeed(uploadAdmissionMicroCredits(monthly)));
		}
		expect(billing).toContain(
			`A month is counted as ${STORAGE_BILLING_DAYS_PER_MONTH} days`,
		);
		expect(billing).toContain(
			`covers ${UPLOAD_ADMISSION_DAYS} days of storage`,
		);
		expect(rest).toContain(`covers ${UPLOAD_ADMISSION_DAYS} days of storage`);
	});

	it("works every first month example out from the pricing functions", () => {
		const tiers: Record<string, InfraResolutionTier> = {
			"1080p": "1080p",
			"1440p": "1440p",
			"4K": "2160p",
		};
		const rows = tableRows(billing, "### The first month");
		expect(rows).toHaveLength(3);
		for (const [video, firstMonth, perDay] of rows) {
			const match = /^([\d,]+) minutes at (\S+)$/.exec(video ?? "");
			expect(match, video).not.toBeNull();
			const tier = tiers[match?.[2] ?? ""];
			expect(tier, video).toBeDefined();
			if (!tier) continue;
			const minutes = Number(match?.[1]?.replaceAll(",", ""));
			expect(firstMonth).toBe(
				formatCharge(
					firstMonthStorageMicroCredits({
						durationSeconds: minutes * 60,
						tier,
					}),
				),
			);
			expect(perDay).toBe(
				formatCharge(
					dailyStorageMicroCredits({
						...emptyStorageMinutes(),
						[tier]: minutes,
					}),
				),
			);
		}
		const twentyMinutes4K = firstMonthStorageMicroCredits({
			durationSeconds: 1200,
			tier: "2160p",
		});
		expect(billing).toContain(
			`With ${formatNeed(uploadAdmissionMicroCredits(0, twentyMinutes4K))} of credit and nothing else in flight, one 20 minute video billed at 4K is accepted. Three of them in flight need ${formatNeed(uploadAdmissionMicroCredits(0, 3 * twentyMinutes4K))}.`,
		);
		expect(billing).toContain(
			`The month is ${STORAGE_BILLING_DAYS_PER_MONTH} UTC days`,
		);
	});

	it("states the first month rule and its example the same way in the billing and get started docs", () => {
		const rule =
			"Each video is charged one month of storage when it first becomes ready, then daily once that month is over. Uploading and encoding are free.";
		const tenMinutes = { durationSeconds: 600, tier: "1080p" as const };
		const example = `A 10 minute 1080p video costs ${formatCharge(firstMonthStorageMicroCredits(tenMinutes))} when it becomes ready, then ${formatCharge(dailyStorageMicroCredits({ ...emptyStorageMinutes(), "1080p": 10 }))} a day after its first month.`;

		for (const doc of [billing, getStarted]) {
			expect(doc).toContain(rule);
			expect(doc).toContain(example);
		}
		expect(billing).toContain(
			"Videos that were ready before November 13, 2026 are not charged a first month.",
		);
		expect(billing).not.toMatch(/\b(before|from) today\b/i);
	});

	it("says in the billing and REST docs that a video deleted while it is processed pays its first month", () => {
		const deleted =
			"A video deleted while it is being processed is charged its first month too";
		expect(billing).toContain(deleted);
		expect(rest).toContain(deleted);
		expect(rest).not.toMatch(/\b(before|from) today\b/i);
	});

	it("says grace can follow any storage charge, first month or daily", () => {
		const outOfCredit =
			"| `402` | `out_of_credit` | The app is in `grace` or `paused` because a storage or delivery charge could not be paid. The message says how much to add |";
		const graceStanding =
			"grace: a storage or delivery charge was more than the balance, uploads are blocked";
		const specText = JSON.stringify(developerOpenApiSpec("https://cap.so"));

		expect(rest).toContain(outOfCredit);
		expect(specText).toContain(graceStanding);
		for (const text of [rest, billing, specText]) {
			expect(text).not.toMatch(
				/daily storage charge (could not be paid|was more than)/,
			);
		}
	});

	it("works every speech example out from the pricing functions", () => {
		const rows = tableRows(billing, "## Speech to text");
		expect(rows).toHaveLength(5);
		for (const [audio, billedAs, cost] of rows) {
			const match = /^([\d.,]+) (seconds?|hours?)$/.exec(audio ?? "");
			expect(match, audio).not.toBeNull();
			const seconds =
				Number(match?.[1]?.replaceAll(",", "")) *
				(match?.[2]?.startsWith("hour") ? 3600 : 1);
			const billed = transcriptionBilledSeconds(seconds);

			expect(billedAs).toBe(
				`${billed.toLocaleString("en-US")} ${billed === 1 ? "second" : "seconds"}`,
			);
			expect(cost).toBe(formatCharge(transcriptionMicroCredits(seconds)));
		}
	});

	it("states the hold the way the hold is sized", () => {
		const min = formatNeed(TRANSCRIPT_MIN_START_BALANCE_MICRO_CREDITS);
		const full = formatNeed(TRANSCRIPT_FULL_HOLD_MICRO_CREDITS);

		expect(transcriptHoldForSourceBytes(179_999)).toBe(
			TRANSCRIPT_MIN_START_BALANCE_MICRO_CREDITS,
		);
		expect(transcriptHoldForSourceBytes(180_001)).toBeGreaterThan(
			TRANSCRIPT_MIN_START_BALANCE_MICRO_CREDITS,
		);
		expect(transcriptHoldForSourceBytes(7_200_000)).toBe(
			TRANSCRIPT_FULL_HOLD_MICRO_CREDITS,
		);
		expect(transcriptHoldForSourceBytes(7_199_000)).toBeLessThan(
			TRANSCRIPT_FULL_HOLD_MICRO_CREDITS,
		);
		expect(transcriptHoldForSourceBytes(null)).toBe(
			TRANSCRIPT_FULL_HOLD_MICRO_CREDITS,
		);
		const sentence = `A file under 180 KB holds ${min}, a file of 7.2 MB or more holds the full ${full}, and a URL that does not report its size holds ${full}.`;
		expect(billing).toContain(sentence);
		expect(rest).toContain(
			`a file under 180 KB holds ${min}, a file of 7.2 MB or more holds the full ${full}`,
		);
		expect(billing).toContain(
			`Starting a transcript needs an available balance of at least ${min}.`,
		);
	});

	it("states the limits the code enforces", () => {
		expect(billing).toContain(
			`One purchase is from ${wholeDollars(TOP_UP_MIN_CENTS)} to ${wholeDollars(TOP_UP_MAX_CENTS)}`,
		);
		expect(
			fs.readFileSync(path.join(process.cwd(), "public/llms-full.txt"), "utf8"),
		).toContain(
			`top-ups from ${wholeDollars(TOP_UP_MIN_CENTS)} to ${wholeDollars(TOP_UP_MAX_CENTS)}, codes`,
		);
		expect(billing).toContain(
			`Cap Pro includes $${PRO_MONTHLY_CREDIT_DOLLARS} of credit every month`,
		);
		expect(billing).toContain(
			`The amount you set, from ${wholeDollars(AUTO_TOP_UP_MIN_AMOUNT_CENTS)} to ${wholeDollars(AUTO_TOP_UP_MAX_AMOUNT_CENTS)}.`,
		);
		expect(billing).toContain(
			`The threshold is from ${formatCredits(AUTO_TOP_UP_MIN_THRESHOLD_MICRO_CREDITS).replace(".00", "")} to ${formatCredits(AUTO_TOP_UP_MAX_THRESHOLD_MICRO_CREDITS).replace(".00", "")}.`,
		);
		expect(billing).toContain(
			`${INFRA_GRACE_DAYS} days after the app first fell short`,
		);
		expect(billing).toContain(
			"- **When.** As soon as the available balance falls below your threshold.",
		);
		expect(billing).toContain(
			`up to ${AUTO_TOP_UP_DAILY_LIMIT} top-ups in any 24 hours, and at most ${wholeDollars(AUTO_TOP_UP_OWNER_DAILY_LIMIT_CENTS)} a day across all your apps.`,
		);
		expect(billing).toContain(`${LEDGER_PAGE_SIZE} to a page`);
		expect(billing).toContain(
			`reads ${formatCredits(2_999_901)} and never $30.00`,
		);
	});

	it("gives the times the daily job is scheduled for", () => {
		const { crons } = JSON.parse(
			fs.readFileSync(path.join(process.cwd(), "vercel.json"), "utf8"),
		) as { crons: { path: string; schedule: string }[] };
		const schedule = crons.find(
			(cron) => cron.path === "/api/cron/developer-storage",
		)?.schedule;

		expect(schedule).toBe("41 */6 * * *");
		const times = "at 00:41, 06:41, 12:41 and 18:41 UTC";
		expect(billing.split(times)).toHaveLength(3);
	});

	it("states receipts, expiry and refunds only in the agreed sentences", () => {
		for (const sentence of POLICY_SENTENCES) {
			expect(billing.split(sentence), sentence).toHaveLength(2);
		}
	});

	it("leaves the open policy questions and uncharged prices out", () => {
		const unagreed = POLICY_SENTENCES.reduce(
			(doc, sentence) => doc.replace(sentence, ""),
			billing,
		);
		for (const word of [
			"refund",
			"refunds",
			"refunded",
			"expire",
			"expires",
			"expiry",
			"tax",
			"taxes",
			"vat",
			"invoice",
			"invoices",
			"receipt",
			"receipts",
			"watched",
		]) {
			expect(unagreed, word).not.toMatch(new RegExp(`\\b${word}\\b`, "i"));
		}
		expect(billing).not.toContain(String.fromCodePoint(0x2014));
		expect(rest).not.toMatch(/\bwatched\b/i);
		expect(rest.split(DELIVERY_SENTENCE)).toHaveLength(2);
		expect(DELIVERY_SENTENCE).not.toMatch(/bill|price|charge|cost|credit|\$/i);
		expect(rest).toMatch(DELIVERY_EXAMPLE);
	});

	it("documents delivery billing and its ledger rows the way the code writes them", () => {
		const definition =
			"A delivered minute is a minute of video your viewers' players download. Delivered minutes are the media seconds in the video bytes we actually send, counting part of a segment in proportion; transfers the viewer abandons part-way aren't counted. For HLS it counts the exact seconds of the segments served, from each segment's EXTINF duration and EXT-X-BYTERANGE range. For MP4 downloads it counts the bytes served divided by the file's average bytes per second. Playlists, posters, `HEAD` requests, responses other than `200` or `206` and empty responses are never counted.";
		const spec = developerOpenApiSpec("https://cap.so") as unknown as {
			components: {
				schemas: {
					Transaction: {
						properties: {
							type: { description: string };
							referenceType: { enum: (string | null)[] };
						};
					};
					Usage: { properties: { rates: { properties: object } } };
				};
			};
		};
		const transaction = spec.components.schemas.Transaction.properties;

		for (const doc of [billing, getStarted]) {
			expect(doc).toContain(definition);
		}
		for (const doc of [billing, rest, getStarted]) {
			expect(doc).not.toMatch(/\b(before|from) today\b/i);
		}
		for (const sentence of definition.split(/(?<=\.) (?=[A-Z])/).slice(1)) {
			expect(rest.split(sentence), sentence).toHaveLength(2);
			expect(billing.split(sentence), sentence).toHaveLength(2);
		}
		expect(billing).toContain(
			"Delivery follows the same balance, shortfall and grace rules as storage.",
		);
		expect(billing).toContain(INFRA_DELIVERY_BILLED_FROM_TEXT);
		expect(billing).toContain(
			"Each day is charged once from the app's credit balance, when its figures become final.",
		);
		expect(billing).toContain(
			"Three things are charged: stored video, delivered video and speech to text. Uploading and encoding are free.",
		);
		expect(billing).toContain("or one day of delivery,");
		expect(billing).not.toMatch(/abandonedBytes/i);
		expect(billing).toContain("| Delivery | The UTC day it charges |");
		expect(rest).toContain(
			`| \`${DELIVERY_DAY_TRANSACTION_TYPE}\` | Delivery | \`${DELIVERY_DAY_REFERENCE_TYPE}\` | The UTC day, as \`YYYY-MM-DD\` |`,
		);
		expect(transaction.type.description).toContain(
			`${DELIVERY_DAY_TRANSACTION_TYPE} (one row per app per delivered day)`,
		);
		expect(transaction.referenceType.enum).toContain(
			DELIVERY_DAY_REFERENCE_TYPE,
		);
		expect(
			Object.keys(spec.components.schemas.Usage.properties.rates.properties),
		).toContain("deliveryDollarsPer1000Minutes");
		expect(rest).not.toContain("The delivery price is not in `rates`.");
		expect(billing).toContain(
			'labelled "Delivery", with the UTC day as its reference.',
		);
	});
});

describe("examples in the REST API reference", () => {
	it("prices the transcript example by the rule it states", () => {
		const { data } = jsonAfter(rest, "#### Get Transcript");

		expect(data.durationSeconds).toBe(754.2);
		expect(transcriptionBilledSeconds(data.durationSeconds)).toBe(754);
		expect(data.costMicroCredits).toBe(
			transcriptionMicroCredits(data.durationSeconds),
		);
		expect(data.costMicroCredits).toBe(2094);
		expect(data.costDollars).toBe(
			data.costMicroCredits / MICRO_CREDITS_PER_DOLLAR,
		);
		expect(rest).toContain(
			"754.2 seconds, billed as 754 seconds: 754 × 10,000 ÷ 3,600 is 2,094.4, so it costs 2,094 micro-credits",
		);
		expect(rest).not.toContain("2097");
	});

	it("writes the upload refusal example the way the API words it", () => {
		const body = jsonAfter(rest, "The `402` body says how much is needed:");
		const refusal = uploadAdmissionError(
			uploadAdmission({
				balanceMicroCredits: body.balanceMicroCredits,
				standing: { state: "active", pausesAt: null },
				lastOwedMicroCredits: 0,
				storage: {
					dailyCharge: { monthlyMicroCredits: 0 },
					firstMonthMicroCredits: body.requiredMicroCredits,
				},
			}),
			"app_789",
		);

		expect(body).toEqual(refusal);
		expect(body.message).toMatch(/^Not enough credit /);
		expect(body.message).toContain(
			`needs ${formatNeed(body.requiredMicroCredits)}, enough for the first month of storage`,
		);
		expect(body.message).toContain(
			`The balance is ${formatCredits(body.balanceMicroCredits)}, so add at least ${formatNeed(body.shortfallMicroCredits)}.`,
		);
		expect(body.balanceMicroCredits + body.shortfallMicroCredits).toBe(
			body.requiredMicroCredits,
		);
	});

	it("keeps the usage example consistent with the pricing functions", () => {
		const { data } = jsonAfter(rest, "### Get Usage");
		const daily = data.storage.dailyChargeMinutesByTier;
		const monthly = monthlyStorageMicroCredits(daily);

		expect(data.balanceDollars).toBe(creditDollars(data.balanceMicroCredits));
		expect(data.storage.monthlyMicroCredits).toBe(Math.round(monthly));
		expect(data.storage.storedMonthlyMicroCredits).toBe(
			Math.round(monthlyStorageMicroCredits(data.storage.minutesByTier)),
		);
		expect(data.storage.dailyMicroCredits).toBe(
			dailyStorageMicroCredits(daily),
		);
		for (const tier of INFRA_RESOLUTION_TIERS) {
			expect(daily[tier]).toBeLessThanOrEqual(data.storage.minutesByTier[tier]);
		}
		expect(data.upload.requiredMicroCredits).toBe(
			uploadAdmissionMicroCredits(monthly),
		);
		expect(
			Object.values(
				data.storage.minutesByTier as Record<string, number>,
			).reduce((sum, minutes) => sum + minutes, 0),
		).toBe(data.totalDurationMinutes);
		expect(data.rates.storageDollarsPer1000MinutesPerMonth).toEqual(
			INFRA_STORAGE_DOLLARS_PER_1000_MINUTES_PER_MONTH,
		);
		expect(data.rates.deliveryDollarsPer1000Minutes).toBe(
			INFRA_DELIVERY_DOLLARS_PER_1000_MINUTES,
		);
		expect(data.rates.speechDollarsPerHour).toBe(SPEECH_DOLLARS_PER_HOUR);
		expect(data.rates.uploadAdmissionDays).toBe(UPLOAD_ADMISSION_DAYS);
		expect(Object.keys(data.delivery)).toEqual([
			"minutes",
			"minutesByTier",
			"finalThrough",
		]);
		expect(data.delivery.finalThrough).toMatch(/^\d{4}-\d{2}-\d{2}$/);
		expect(
			Object.values(
				data.delivery.minutesByTier as Record<string, number>,
			).reduce((sum, minutes) => sum + minutes, 0),
		).toBe(data.delivery.minutes);
		expect(Object.keys(data.delivery.minutesByTier)).toEqual([
			"360p",
			"720p",
			"1080p",
			"1440p",
			"2160p",
		]);
		expect(rest).toContain(
			`2,999,901 micro-credits is \`"${creditDollars(2_999_901)}"\``,
		);
	});

	it("keeps the transactions example adding up", () => {
		const { data, pagination } = jsonAfter(rest, "### List Transactions");

		expect(pagination).toEqual({ limit: 2, offset: 0, hasMore: false });
		for (const entry of data) {
			expect(entry.amountDollars).toBe(
				signedCreditDollars(entry.amountMicroCredits),
			);
			expect(entry.balanceAfterDollars).toBe(
				creditDollars(entry.balanceAfterMicroCredits),
			);
		}
		expect(data[0].balanceAfterMicroCredits - data[0].amountMicroCredits).toBe(
			data[1].balanceAfterMicroCredits,
		);
		expect(-data[0].amountMicroCredits).toBe(transcriptionMicroCredits(754.2));
	});
});
