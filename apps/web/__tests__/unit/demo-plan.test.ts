import { describe, expect, it, vi } from "vitest";

const generateText = vi.hoisted(() => vi.fn());
vi.mock("ai", () => ({ generateText }));

const sheet = await import("@/lib/demos/beat-sheet");
const { buildDemoPrompt } = await import("@/lib/demos/prompt");
const { planDemo, DemoPlanUnavailableError } = await import("@/lib/demos/plan");

const moment = (id: number, start: number, clip = 0) => ({
	id,
	clip,
	kind: "click" as const,
	start,
	end: start + 2,
	at: start + 0.5,
	focus: { x: 0.2, y: 0.2, w: 0.3, h: 0.3 },
	weight: 1,
});

const request = sheet.demoPlanRequestSchema.parse({
	goal: "Show the export",
	signals: {
		version: 1,
		clips: [{ clip: 0, duration: 60, frameWidth: 3200, frameHeight: 2000 }],
		moments: [moment(1, 2), moment(2, 10), moment(3, 20)],
	},
	frames: [{ moment: 1, when: "result", jpegBase64: "AAAA" }],
});

describe("parseBeatSheet", () => {
	it("reads a fenced answer and keeps only moments the recording has", () => {
		const plan = sheet.parseBeatSheet(
			'```json\n{"title":"T","look":{"theme":"dark","backdrop":["#101014","#22223a"]},"beats":[{"type":"card","text":"Hello"},{"type":"clip","moments":[3,1,99,1],"shot":"element"},{"type":"clip","moments":[42]}]}\n```',
			request.signals.moments,
		);
		expect(plan.look).toEqual({
			style: "demo",
			theme: "dark",
			backdrop: ["#101014", "#22223a"],
			motion: "flat",
			music: true,
		});
		expect(plan.beats).toEqual([
			{ type: "card", text: "Hello" },
			{ type: "clip", moments: [1, 3], shot: "element", pace: "auto" },
		]);
	});

	it("falls back on a shot or a focus it does not understand", () => {
		const plan = sheet.parseBeatSheet(
			'{"beats":[{"type":"clip","moments":[2],"shot":"dolly","focus":{"x":0.9,"y":0.9,"w":0.5,"h":0.5}}]}',
			request.signals.moments,
		);
		expect(plan.beats).toEqual([
			{ type: "clip", moments: [2], shot: "auto", pace: "auto" },
		]);
	});

	it("shows a moment only the first time it is named", () => {
		const plan = sheet.parseBeatSheet(
			'{"beats":[{"type":"clip","moments":[1,2]},{"type":"clip","moments":[2,3]},{"type":"clip","moments":[1]}]}',
			request.signals.moments,
		);
		expect(
			plan.beats.map((beat) => beat.type === "clip" && beat.moments),
		).toEqual([[1, 2], [3]]);
	});

	it("refuses an answer with no usable clip", () => {
		expect(() =>
			sheet.parseBeatSheet(
				'{"beats":[{"type":"card","text":"Only words"}]}',
				request.signals.moments,
			),
		).toThrow(sheet.DemoPlanInvalidError);
		expect(() =>
			sheet.parseBeatSheet("no plan here", request.signals.moments),
		).toThrow(sheet.DemoPlanInvalidError);
	});
});

describe("demoPlanRequestSchema", () => {
	it("refuses frames that are not base64 and too many frames", () => {
		const frame = { moment: 1, when: "result", jpegBase64: "AAAA" };
		expect(
			sheet.demoPlanRequestSchema.safeParse({
				...request,
				frames: [{ ...frame, jpegBase64: "<script>" }],
			}).success,
		).toBe(false);
		expect(
			sheet.demoPlanRequestSchema.safeParse({
				...request,
				frames: Array.from({ length: sheet.DEMO_MAX_FRAMES + 1 }, () => frame),
			}).success,
		).toBe(false);
	});
});

describe("buildDemoPrompt", () => {
	it("puts the recording between the boundary markers", () => {
		const prompt = buildDemoPrompt(request, "abc123");
		expect(prompt.user).toContain("<<<abc123");
		expect(prompt.user).toContain("abc123>>>");
		expect(prompt.user).toContain(
			"What the person wants to show: Show the export",
		);
		expect(prompt.user.match(/"id":/g)).toHaveLength(3);
	});
});

describe("planDemo", () => {
	const selection = (label: string) => ({ label, model: () => label as never });

	it("asks the next model when an answer is not a beat sheet", async () => {
		generateText
			.mockResolvedValueOnce({ text: "I cannot do that" })
			.mockResolvedValueOnce({
				text: '{"beats":[{"type":"clip","moments":[1]}]}',
			});
		const planned = await planDemo({
			request,
			chain: [selection("first"), selection("second")],
		});
		expect(planned.model).toBe("second");
		expect(planned.plan.beats).toHaveLength(1);
		const call = generateText.mock.calls[0]?.[0];
		expect(call.messages[0].content.at(-1)).toEqual({
			type: "file",
			data: "AAAA",
			mediaType: "image/jpeg",
		});
	});

	it("reports when no model planned the demo", async () => {
		generateText.mockReset();
		generateText.mockRejectedValue(new Error("down"));
		await expect(
			planDemo({ request, chain: [selection("only")] }),
		).rejects.toBeInstanceOf(DemoPlanUnavailableError);
	});
});
