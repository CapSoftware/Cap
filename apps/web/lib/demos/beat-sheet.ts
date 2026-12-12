import { z } from "zod";

export const DEMO_PLAN_BODY_MAX_BYTES = 4_000_000;
export const DEMO_MAX_MOMENTS = 200;
export const DEMO_MAX_FRAMES = 24;
export const DEMO_FRAME_MAX_BASE64_CHARS = 400_000;
export const DEMO_MAX_BEATS = 40;

const unit = z.number().finite().min(-1).max(2);
const rect = z.object({ x: unit, y: unit, w: unit, h: unit });
const seconds = z.number().finite().min(0).max(86_400);

const moment = z.object({
	id: z.number().int().min(1).max(100_000),
	clip: z.number().int().min(0).max(1_000),
	kind: z.enum(["click", "type", "press", "scroll", "change", "wander"]),
	start: seconds,
	end: seconds,
	at: seconds,
	done: seconds.optional(),
	point: z.tuple([unit, unit]).optional(),
	text: z.string().max(2_000).optional(),
	label: z.string().max(200).optional(),
	focus: rect,
	action: rect.optional(),
	result: rect.optional(),
	changed: rect.optional(),
	containers: z.array(rect).max(6).optional(),
	fill: z.number().finite().min(0).max(1).optional(),
	content: rect.optional(),
	weight: z.number().finite().min(0).max(1),
});

const clip = z.object({
	clip: z.number().int().min(0).max(1_000),
	duration: seconds,
	frameWidth: z.number().int().min(1).max(20_000),
	frameHeight: z.number().int().min(1).max(20_000),
	luma: z.number().finite().min(0).max(1).optional(),
});

export const demoPlanRequestSchema = z.object({
	goal: z.string().max(500).nullish(),
	style: z.enum(["demo", "tutorial", "launch"]).nullish(),
	signals: z.object({
		version: z.number().int().min(1).max(100),
		clips: z.array(clip).min(1).max(16),
		moments: z.array(moment).min(1).max(DEMO_MAX_MOMENTS),
	}),
	frames: z
		.array(
			z.object({
				moment: z.number().int().min(1).max(100_000),
				when: z.enum(["action", "result"]),
				jpegBase64: z
					.string()
					.min(1)
					.max(DEMO_FRAME_MAX_BASE64_CHARS)
					.regex(/^[A-Za-z0-9+/]+=*$/),
			}),
		)
		.max(DEMO_MAX_FRAMES)
		.default([]),
});

export type DemoPlanRequest = z.infer<typeof demoPlanRequestSchema>;
export type DemoMoment = z.infer<typeof moment>;

const hex = z.string().regex(/^#[0-9a-fA-F]{6}$/);
const shot = z.enum(["auto", "wide", "closeup", "element", "fullbleed"]);
const pace = z.enum(["auto", "real", "fast"]);

const card = z.object({
	type: z.literal("card"),
	text: z.string().trim().min(1).max(120),
	subtext: z.string().trim().max(160).nullish(),
	seconds: z.number().finite().min(1).max(6).nullish(),
});

const clipBeat = z.object({
	type: z.literal("clip"),
	moments: z.array(z.number().int()).min(1).max(20),
	shot: shot.catch("auto").default("auto"),
	focus: rect.nullish().catch(undefined),
	pace: pace.catch("auto").default("auto"),
	caption: z.string().trim().max(80).nullish(),
});

const beatSheet = z.object({
	title: z.string().trim().max(120).nullish(),
	look: z
		.object({
			style: z
				.enum(["demo", "tutorial", "launch"])
				.catch("demo")
				.default("demo"),
			theme: z.enum(["light", "dark"]).catch("light").default("light"),
			backdrop: z.tuple([hex, hex]).nullish().catch(undefined),
			accent: hex.nullish().catch(undefined),
			motion: z.enum(["flat", "cinematic"]).catch("flat").default("flat"),
			music: z.boolean().catch(true).default(true),
		})
		.default({ style: "demo", theme: "light", motion: "flat", music: true }),
	beats: z
		.array(z.discriminatedUnion("type", [card, clipBeat]))
		.min(1)
		.max(DEMO_MAX_BEATS),
});

export type DemoRect = z.infer<typeof rect>;
export type DemoBeat =
	| { type: "card"; text: string; subtext?: string; seconds?: number }
	| {
			type: "clip";
			moments: number[];
			shot: z.infer<typeof shot>;
			focus?: DemoRect;
			pace: z.infer<typeof pace>;
			caption?: string;
	  };
export type DemoBeatSheet = {
	title?: string;
	look: {
		style: "demo" | "tutorial" | "launch";
		theme: "light" | "dark";
		backdrop?: [string, string];
		accent?: string;
		motion: "flat" | "cinematic";
		music: boolean;
	};
	beats: DemoBeat[];
};

export class DemoPlanInvalidError extends Error {
	constructor(detail: string) {
		super(detail);
		this.name = "DemoPlanInvalidError";
	}
}

function jsonObjectIn(text: string): unknown {
	const start = text.indexOf("{");
	const end = text.lastIndexOf("}");
	if (start < 0 || end <= start)
		throw new DemoPlanInvalidError("no JSON object");
	try {
		return JSON.parse(text.slice(start, end + 1));
	} catch {
		throw new DemoPlanInvalidError("unreadable JSON");
	}
}

const insideFrame = (box: DemoRect) =>
	box.w > 0.02 &&
	box.h > 0.02 &&
	box.x >= -0.01 &&
	box.y >= -0.01 &&
	box.x + box.w <= 1.01 &&
	box.y + box.h <= 1.01;

// The model's answer is a suggestion: anything it names that the recording
// does not have is dropped here, so what reaches the desktop always compiles.
export function parseBeatSheet(
	text: string,
	moments: readonly DemoMoment[],
	requested?: "demo" | "tutorial" | "launch" | null,
): DemoBeatSheet {
	const parsed = beatSheet.safeParse(jsonObjectIn(text));
	if (!parsed.success) throw new DemoPlanInvalidError("wrong shape");
	const known = new Map(moments.map((entry) => [entry.id, entry]));

	const beats: DemoBeat[] = [];
	const shown = new Set<number>();
	for (const beat of parsed.data.beats) {
		if (beat.type === "card") {
			beats.push({
				type: "card",
				text: beat.text,
				...(beat.subtext ? { subtext: beat.subtext } : {}),
				...(beat.seconds ? { seconds: beat.seconds } : {}),
			});
			continue;
		}
		const picked = [...new Set(beat.moments)]
			.filter((id) => !shown.has(id))
			.map((id) => known.get(id))
			.filter((entry): entry is DemoMoment => entry !== undefined)
			.sort((a, b) => a.start - b.start);
		const first = picked[0];
		if (!first) continue;
		const moments = picked
			.filter((entry) => entry.clip === first.clip)
			.map((entry) => entry.id);
		for (const id of moments) shown.add(id);
		beats.push({
			type: "clip",
			moments,
			shot: beat.shot,
			...(beat.focus && insideFrame(beat.focus) ? { focus: beat.focus } : {}),
			pace: beat.pace,
			...(beat.caption ? { caption: beat.caption } : {}),
		});
	}
	if (!beats.some((beat) => beat.type === "clip"))
		throw new DemoPlanInvalidError("no usable clips");

	const { look, title } = parsed.data;
	return {
		...(title ? { title } : {}),
		look: {
			style: requested ?? look.style,
			theme: look.theme,
			...(look.backdrop ? { backdrop: look.backdrop } : {}),
			...(look.accent ? { accent: look.accent } : {}),
			motion: look.motion,
			music: look.music,
		},
		beats,
	};
}
