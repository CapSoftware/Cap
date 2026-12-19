import { randomBytes } from "node:crypto";
import { generateText, type LanguageModel } from "ai";
import {
	type DemoBeatSheet,
	type DemoPlanRequest,
	parseBeatSheet,
} from "./beat-sheet";
import { buildDemoPrompt } from "./prompt";

export const DEMO_PLAN_MAX_OUTPUT_TOKENS = 4_000;

export type DemoModelSelection = {
	label: string;
	model: () => LanguageModel;
	providerOptions?: Record<string, Record<string, string>>;
};

export class DemoPlanUnavailableError extends Error {
	constructor(options?: { cause?: unknown }) {
		super("no model planned the demo", options);
		this.name = "DemoPlanUnavailableError";
	}
}

// Each model in turn gets one try. An answer that does not hold up as a beat
// sheet counts as a failure, so the next model is asked instead.
export async function planDemo(input: {
	request: DemoPlanRequest;
	chain: DemoModelSelection[];
	abortSignal?: AbortSignal;
}): Promise<{ plan: DemoBeatSheet; model: string }> {
	const { request, chain, abortSignal } = input;
	const prompt = buildDemoPrompt(request, randomBytes(8).toString("hex"));
	const content = [
		{ type: "text" as const, text: prompt.user },
		...request.frames.flatMap((frame) => [
			{
				type: "text" as const,
				text: `Moment ${frame.moment}, ${frame.when}:`,
			},
			{
				type: "file" as const,
				data: frame.jpegBase64,
				mediaType: "image/jpeg",
			},
		]),
	];

	let lastError: unknown;
	for (const selection of chain) {
		try {
			const result = await generateText({
				model: selection.model(),
				system: prompt.system,
				messages: [{ role: "user", content }],
				maxOutputTokens: DEMO_PLAN_MAX_OUTPUT_TOKENS,
				providerOptions: selection.providerOptions,
				abortSignal,
			});
			return {
				plan: parseBeatSheet(
					result.text,
					request.signals.moments,
					request.style,
				),
				model: selection.label,
			};
		} catch (error) {
			lastError = error;
			if (abortSignal?.aborted) throw error;
		}
	}
	throw new DemoPlanUnavailableError({ cause: lastError });
}
