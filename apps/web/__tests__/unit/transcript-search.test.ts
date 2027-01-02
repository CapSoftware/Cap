import { DrizzleQueryError } from "drizzle-orm";
import { describe, expect, it } from "vitest";
import {
	buildTranscriptSearchDocument,
	findTranscriptMoments,
	MAX_TRANSCRIPT_SEARCH_CONTENT_LENGTH,
	transcriptSearchFailure,
	transcriptSearchWords,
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
				before: "…The Stripe webhook ",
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

	it("never cuts a character in half", () => {
		const cut = (caption: string) =>
			findTranscriptMoments(
				buildTranscriptSearchDocument(
					`WEBVTT\n\n00:00:01.000 --> 00:00:03.000\n${caption}\n`,
				),
				"stripe",
				1,
			).moments[0];

		expect(cut("\u{1F600}mischaracterizationsXX-stripe")?.before).toBe(
			"\u2026mischaracterizationsXX-",
		);
		expect(cut(`x\u0E31${"\u0E01".repeat(22)}-stripe`)?.before).toBe(
			`\u2026${"\u0E01".repeat(22)}-`,
		);
		expect(cut(`stripe-${"a".repeat(46)}\u{1F600}bc`)?.after).toBe(
			`-${"a".repeat(46)}\u{1F600}\u2026`,
		);
	});

	it("returns nothing for a blank query or a miss", () => {
		expect(findTranscriptMoments(document, "   ", 3).total).toBe(0);
		expect(findTranscriptMoments(document, "kubernetes", 3).moments).toEqual(
			[],
		);
	});
});

describe("findTranscriptMoments with punctuated captions", () => {
	const document = buildTranscriptSearchDocument(`WEBVTT

00:00:01.000 --> 00:00:02.000
Hello everyone.

00:00:02.000 --> 00:00:04.000
Welcome to the demo.

00:00:04.000 --> 00:00:05.000
Honestly,

00:00:05.000 --> 00:00:07.000
it's a small one,

00:00:07.000 --> 00:00:09.000
so I'll have it done by Friday.

00:00:09.000 --> 00:00:12.000
She said your plan was a capital idea \u2764\uFE0Fmostly.

00:00:12.000 --> 00:00:14.000
It sounds like you can take it, or can't you?

00:00:14.000 --> 00:00:17.000
At 10:30 O'Brien at AT&T paid US$20 or 20 € to A/B C#, C++ and .NET 3.5, up 10% under § 5 in हिन्दी घरों में.

00:00:17.000 --> 00:00:20.000
The net for plan C is 3, 5 or 10, 30 people at the 20 desks.
`);
	const search = (query: string) =>
		findTranscriptMoments(document, query, 3).moments.map(
			({ seconds, match }) => ({ seconds, match }),
		);

	it("finds a phrase across the punctuation and cue breaks between its words", () => {
		expect(search("everyone welcome")).toEqual([
			{ seconds: 1, match: "everyone. Welcome" },
		]);
		expect(search("small one so")).toEqual([
			{ seconds: 5, match: "small one, so" },
		]);
		expect(search("idea mostly")).toEqual([
			{ seconds: 9, match: "idea \u2764\uFE0Fmostly" },
		]);
	});

	it("ignores the punctuation around words and the style of apostrophe", () => {
		for (const query of [
			"honestly it's a small one",
			"honestly, it’s a small one!",
			"honestly,it's a small one",
			"honestly:it's a small one",
		])
			expect(search(query)).toEqual([
				{ seconds: 4, match: "Honestly, it's a small one" },
			]);
		expect(search("?!")).toEqual([]);
	});

	it("does not match inside other words", () => {
		for (const query of [
			"he said",
			"our plan",
			"api",
			"every one",
			"0 desks",
			"1",
			"दी घर",
			"हिन्दू घर",
		])
			expect(search(query)).toEqual([]);
		expect(search("mostly")).toEqual([{ seconds: 9, match: "mostly" }]);
	});

	it("keeps the symbols typed with a word", () => {
		expect(search("it's")).toEqual([{ seconds: 5, match: "it's" }]);
		expect(search("can’t")).toEqual([{ seconds: 12, match: "can't" }]);
		for (const match of [
			"AT&T",
			"$20",
			"20 €",
			"A/B",
			"C#",
			"C++",
			".NET",
			"3.5",
			"10:30",
			"10%",
			"§ 5",
		])
			expect(search(match)).toEqual([{ seconds: 14, match }]);
		for (const [query, match] of [
			["us $20", "US$20"],
			["20€", "20 €"],
			["10 %", "10%"],
			["at & t", "AT&T"],
		] as const)
			expect(search(query)).toEqual([{ seconds: 14, match }]);
		expect(search("3,5")).toEqual([]);
		expect(search("€ 20")).toEqual([]);
		for (const symbol of "#%&*/@§٪°") expect(search(`20${symbol}`)).toEqual([]);
	});

	it("matches an unfinished last word only when another word comes first", () => {
		expect(search("done by fri")).toEqual([
			{ seconds: 7, match: "done by Fri" },
		]);
		expect(search("o'bri")).toEqual([{ seconds: 14, match: "O'Bri" }]);
		expect(search("don by friday")).toEqual([]);
		expect(search("fri")).toEqual([]);
	});

	it("finds a word that ends in more vowel signs", () => {
		expect(search("घर")).toEqual([{ seconds: 14, match: "घरों" }]);
		expect(search("हिन्द")).toEqual([{ seconds: 14, match: "हिन्दी" }]);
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
		expect(moments[1]?.before).toBe("…in İZMİR and the ");
	});

	it("matches the lengthened characters themselves, dotted or not", () => {
		for (const query of ["i̇zmi̇r", "izmir", "ızmır"]) {
			const { moments } = findTranscriptMoments(document, query, 5);

			expect(transcriptSearchWords(query)).toEqual(["izmir"]);
			expect(moments.map((moment) => moment.match)).toEqual(["İZMİR"]);
			expect(moments[0]?.after).toBe(" and the STRIPE WEBHOOK recovered");
		}
		expect(transcriptSearchWords("ışık")).toEqual(
			transcriptSearchWords("Işık"),
		);
	});

	it("highlights whole characters while the last word is being typed", () => {
		const { moments } = findTranscriptMoments(document, "failed in i", 5);

		expect(moments.map((moment) => moment.match)).toEqual(["failed in İ"]);
	});
});

describe("findTranscriptMoments with accents typed as separate characters", () => {
	const document = buildTranscriptSearchDocument(`WEBVTT

00:00:01.000 --> 00:00:03.000
Send me the re\u0301sume\u0301
`);

	it("treats them like the accented letters", () => {
		for (const query of ["r\u00E9sum\u00E9", "re\u0301sume\u0301"]) {
			expect(transcriptSearchWords(query)).toEqual(["r\u00E9sum\u00E9"]);
			expect(findTranscriptMoments(document, query, 3).total).toBe(1);
		}
		expect(transcriptSearchWords(document.content)).not.toContain("re");
		expect(findTranscriptMoments(document, "re", 3).total).toBe(0);
	});

	it.each([
		["i\u0307stanbul", ["İstanbul", "istanbul", "ISTANBUL"]],
		["İ\u030Bstanbul", ["i\u0307\u030Bstanbul", "i\u030Bstanbul"]],
		["li\u0307\u0301nas", ["l\u00EDnas", "LI\u0307\u0301NAS"]],
		["J\u030Cavan", ["\u01F0avan", "j\u030Cavan"]],
		["ΚΟΣΜΟΣ", ["κοσμος", "κοσμοσ"]],
	])(
		"finds %s however it's typed and shows it as it was written",
		(written, typed) => {
			const document = buildTranscriptSearchDocument(
				`WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nto ${written} and back\n`,
			);
			const words = transcriptSearchWords(document.content);

			for (const query of [written, ...typed]) {
				expect(findTranscriptMoments(document, query, 3).moments).toEqual([
					{ seconds: 1, before: "to ", match: written, after: " and back" },
				]);
				expect(words).toEqual(
					expect.arrayContaining(transcriptSearchWords(query)),
				);
			}
		},
	);

	it("drops the thousands on one letter that would be slow to compose", () => {
		const { content } = buildTranscriptSearchDocument(
			`WEBVTT\n\n00:00:01.000 --> 00:00:03.000\na${"\u0301\u0323".repeat(500)}b\n`,
		);
		expect(content.length).toBeLessThan(40);
		expect(content.endsWith("b")).toBe(true);
	});
});

describe("transcriptSearchFailure", () => {
	it("gives the reason a query failed without the values in it", () => {
		const reason = new Error("connect ECONNREFUSED");
		const failure = new DrizzleQueryError("insert", ["sealed text"], reason);

		expect(failure.message).toContain("sealed text");
		for (const error of [failure, reason, new AggregateError([reason])])
			expect(transcriptSearchFailure(error)).toBe("connect ECONNREFUSED");
	});
});
