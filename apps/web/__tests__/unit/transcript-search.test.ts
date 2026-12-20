import { describe, expect, it } from "vitest";
import {
	buildTranscriptSearchDocument,
	findTranscriptMoments,
	MAX_TRANSCRIPT_SEARCH_CONTENT_LENGTH,
} from "@/lib/transcript-search";

const vtt = `WEBVTT

1
00:00:01.000 --> 00:00:04.000
Welcome everyone to the weekly sync

2
00:01:12.500 --> 00:01:16.000
The Stripe webhook
keeps retrying

3
00:01:16.000 --> 00:01:20.000
after the deploy so we should fix the Stripe

4
00:10:05.000 --> 00:10:09.000
webhook handler before Friday
`;

describe("buildTranscriptSearchDocument", () => {
	it("joins cues with single spaces and records where each one starts", () => {
		const document = buildTranscriptSearchDocument(vtt);

		expect(document.content).toBe(
			"Welcome everyone to the weekly sync The Stripe webhook keeps retrying after the deploy so we should fix the Stripe webhook handler before Friday",
		);
		expect(document.cues.starts).toEqual([1, 72, 76, 605]);
		expect(
			document.cues.offsets.map((offset) =>
				document.content.slice(offset, offset + 7),
			),
		).toEqual(["Welcome", "The Str", "after t", "webhook"]);
	});

	it("returns an empty document for a transcript without cues", () => {
		expect(buildTranscriptSearchDocument("WEBVTT\n")).toEqual({
			content: "",
			cues: { offsets: [], starts: [] },
		});
	});

	it("stops before the content limit instead of cutting a cue in half", () => {
		const cue = (index: number) =>
			`00:00:${String(index % 60).padStart(2, "0")}.000 --> 00:00:59.000\n${"word ".repeat(2_000)}\n`;
		const long = `WEBVTT\n\n${Array.from({ length: 60 }, (_, index) => cue(index)).join("\n")}`;
		const document = buildTranscriptSearchDocument(long);

		expect(document.content.length).toBeLessThanOrEqual(
			MAX_TRANSCRIPT_SEARCH_CONTENT_LENGTH,
		);
		expect(document.content.endsWith("word")).toBe(true);
		expect(document.cues.offsets.length).toBeLessThan(60);
	});
});

describe("findTranscriptMoments", () => {
	const document = buildTranscriptSearchDocument(vtt);

	it("finds a phrase whatever its case and returns the cue's start time", () => {
		const { moments, total } = findTranscriptMoments(
			document,
			"KEEPS retrying",
			3,
		);

		expect(total).toBe(1);
		expect(moments).toEqual([
			{
				seconds: 72,
				before: "…everyone to the weekly sync The Stripe webhook ",
				match: "keeps retrying",
				after: " after the deploy so we should fix the Stripe…",
			},
		]);
	});

	it("matches a phrase spoken across two cues at the cue where it begins", () => {
		const { moments, total } = findTranscriptMoments(
			document,
			"stripe  webhook",
			3,
		);

		expect(total).toBe(2);
		expect(moments.map((moment) => moment.seconds)).toEqual([72, 76]);
		expect(moments[1]?.match).toBe("Stripe webhook");
	});

	it("counts every matching cue but returns only the requested number", () => {
		const { moments, total } = findTranscriptMoments(document, "the", 2);

		expect(moments).toHaveLength(2);
		expect(total).toBe(3);
	});

	it("returns nothing for a blank query or a miss", () => {
		expect(findTranscriptMoments(document, "   ", 3).total).toBe(0);
		expect(findTranscriptMoments(document, "kubernetes", 3).moments).toEqual(
			[],
		);
	});
});

describe("findTranscriptMoments with text that changes length in lowercase", () => {
	const document = buildTranscriptSearchDocument(`WEBVTT

00:00:03.000 --> 00:00:06.000
İstanbul office. The Stripe webhook failed

00:00:09.000 --> 00:00:12.000
in İZMİR and the STRIPE WEBHOOK recovered
`);

	it("still matches without regard to case and keeps the original text", () => {
		const { moments, total } = findTranscriptMoments(
			document,
			"stripe webhook",
			5,
		);

		expect(total).toBe(2);
		expect(moments.map((moment) => moment.seconds)).toEqual([3, 9]);
		expect(moments.map((moment) => moment.match)).toEqual([
			"Stripe webhook",
			"STRIPE WEBHOOK",
		]);
		expect(moments[0]?.before).toBe("İstanbul office. The ");
		expect(moments[1]?.before).toBe(
			"…The Stripe webhook failed in İZMİR and the ",
		);
	});

	it("matches the lengthened characters themselves", () => {
		const { moments } = findTranscriptMoments(document, "i̇zmi̇r", 5);

		expect(moments.map((moment) => moment.match)).toEqual(["İZMİR"]);
		expect(moments[0]?.after).toBe(" and the STRIPE WEBHOOK recovered");
	});
});
