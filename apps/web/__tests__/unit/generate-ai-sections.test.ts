import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AiModelSelection } from "@/lib/ai/provider";

const generateTextMock = vi.hoisted(() => vi.fn());
const getAiProviderChainMock = vi.hoisted(() => vi.fn());

vi.mock("ai", () => ({
	generateText: generateTextMock,
	APICallError: { isInstance: () => false },
}));

vi.mock("@/lib/ai/provider", () => ({
	getAiProviderChain: getAiProviderChainMock,
	isAiConfigured: vi.fn(() => true),
}));

vi.mock("@cap/database", () => ({
	db: vi.fn(),
}));

vi.mock("@cap/env", () => ({
	serverEnv: () => ({}),
}));

vi.mock("@cap/web-backend/src/Storage/index", () => ({
	Storage: {},
}));

vi.mock("@/lib/workflow-runtime", () => ({
	runWorkflowPromise: vi.fn(),
}));

vi.mock("@/lib/video-storage", () => ({
	decodeStorageVideo: vi.fn(),
}));

vi.mock("workflow", () => ({
	FatalError: class FatalError extends Error {},
}));

vi.mock("server-only", () => ({}));

import { AiUnavailableError } from "@/lib/ai/run";
import { generateMultipleChunks } from "@/workflows/generate-ai";

type Call = {
	prompt: string;
	resolve: (value: { text: string }) => void;
	reject: (error: unknown) => void;
};

const makeSelection = (provider: string): AiModelSelection => ({
	provider: provider as AiModelSelection["provider"],
	modelId: `${provider}-model`,
	model: () => ({}) as ReturnType<AiModelSelection["model"]>,
	supportsStreaming: true,
	supportsTemperature: true,
	defaultMaxOutputTokens: 8000,
});

const sections = (count: number) =>
	Array.from({ length: count }, (_, i) => ({
		text: `Transcript for section ${i + 1}.`,
		startTime: i * 300,
		endTime: i * 300 + 299,
	}));

const sectionAnalysis = (n: number) =>
	JSON.stringify({
		summary: `Summary ${n}.`,
		keyPoints: [`Point ${n}.`],
		chapters: [{ title: `Chapter ${n}`, start: (n - 1) * 300 }],
	});

const finalSummary = JSON.stringify({
	title: "Release plan",
	summary: "I walk through the release plan.",
});

const sectionNumber = (prompt: string) =>
	Number(prompt.match(/This is section (\d+) of/)?.[1]);

function controlledProvider() {
	const calls: Call[] = [];
	let inFlight = 0;
	let maxInFlight = 0;
	const waiters: { count: number; resolve: () => void }[] = [];

	generateTextMock.mockImplementation(({ prompt }: { prompt: string }) => {
		const { promise, resolve, reject } = Promise.withResolvers<{
			text: string;
		}>();
		inFlight += 1;
		maxInFlight = Math.max(maxInFlight, inFlight);
		calls.push({ prompt, resolve, reject });
		for (const waiter of waiters.filter((w) => calls.length >= w.count)) {
			waiter.resolve();
		}
		return promise.finally(() => {
			inFlight -= 1;
		});
	});

	const callsReached = (count: number) => {
		const { promise, resolve } = Promise.withResolvers<void>();
		if (calls.length >= count) resolve();
		else waiters.push({ count, resolve });
		return promise;
	};

	const section = (n: number) => {
		const call = calls.find((c) => sectionNumber(c.prompt) === n);
		if (!call) throw new Error(`Section ${n} was not requested`);
		return call;
	};

	return {
		calls,
		callsReached,
		section,
		maxInFlight: () => maxInFlight,
	};
}

describe("generateMultipleChunks section analysis", () => {
	beforeEach(() => {
		vi.clearAllMocks();
		vi.spyOn(console, "error").mockImplementation(() => {});
		getAiProviderChainMock.mockReturnValue([makeSelection("groq")]);
	});

	afterEach(() => {
		vi.useRealTimers();
	});

	it("analyses at most three sections at once and keeps them in transcript order", async () => {
		const provider = controlledProvider();
		const result = generateMultipleChunks(sections(5), 1500, "Use English.");

		await provider.callsReached(3);
		expect(provider.calls.map((c) => sectionNumber(c.prompt))).toEqual([
			1, 2, 3,
		]);

		provider.section(3).resolve({ text: sectionAnalysis(3) });
		await provider.callsReached(4);
		expect(sectionNumber(provider.calls[3]?.prompt ?? "")).toBe(4);

		provider.section(2).resolve({ text: sectionAnalysis(2) });
		await provider.callsReached(5);
		expect(sectionNumber(provider.calls[4]?.prompt ?? "")).toBe(5);

		provider.section(5).resolve({ text: sectionAnalysis(5) });
		provider.section(4).resolve({ text: sectionAnalysis(4) });
		provider.section(1).resolve({ text: sectionAnalysis(1) });

		await provider.callsReached(6);
		const finalCall = provider.calls[5];
		const finalPrompt = finalCall?.prompt ?? "";
		const order = [1, 2, 3, 4, 5].map((n) =>
			finalPrompt.indexOf(`Summary ${n}.`),
		);
		expect(order.every((position) => position >= 0)).toBe(true);
		expect(order).toEqual([...order].sort((a, b) => a - b));
		finalCall?.resolve({ text: finalSummary });

		await expect(result).resolves.toEqual({
			title: "Release plan",
			summary: "I walk through the release plan.",
			chapters: [1, 2, 3, 4, 5].map((n) => ({
				title: `Chapter ${n}`,
				start: (n - 1) * 300,
			})),
		});
		expect(provider.maxInFlight()).toBe(3);
	});

	it("still skips a section whose output is unusable and numbers the fallback in order", async () => {
		const provider = controlledProvider();
		const result = generateMultipleChunks(sections(4), 1200, "Use English.");

		await provider.callsReached(3);
		provider.section(2).resolve({ text: "not JSON" });
		await provider.callsReached(4);
		provider.section(4).resolve({ text: sectionAnalysis(4) });
		provider.section(3).resolve({ text: sectionAnalysis(3) });
		provider.section(1).resolve({ text: sectionAnalysis(1) });

		await provider.callsReached(5);
		provider.calls[4]?.resolve({ text: "not JSON either" });

		const { summary } = await result;
		expect(summary).toBe(
			[
				"**Part 1:** Summary 1.",
				"**Part 2:** Summary 3.",
				"**Part 3:** Summary 4.",
				"**Key Points:**\n- Point 1.\n- Point 3.\n- Point 4.",
			].join("\n\n"),
		);
	});

	it("fails with the earliest section's request error and starts no new sections after a failure", async () => {
		const provider = controlledProvider();
		const result = generateMultipleChunks(sections(5), 1500, "Use English.");
		const outcome = result.catch((error: unknown) => error);

		await provider.callsReached(3);
		const earlierOutage = new Error("section 1 outage");
		provider.section(3).reject(new Error("section 3 outage"));
		provider.section(2).reject(new Error("section 2 outage"));
		provider.section(1).reject(earlierOutage);

		const error = await outcome;
		expect(error).toBeInstanceOf(AiUnavailableError);
		expect((error as AiUnavailableError).cause).toBe(earlierOutage);
		expect(provider.calls).toHaveLength(3);
	});

	it("models five 15 s sections finishing in two rounds instead of five", async () => {
		vi.useFakeTimers();
		const providerLatencyMs = 15_000;
		generateTextMock.mockImplementation(({ prompt }: { prompt: string }) => {
			const { promise, resolve } = Promise.withResolvers<{ text: string }>();
			const n = sectionNumber(prompt);
			setTimeout(
				() =>
					resolve({
						text: Number.isNaN(n) ? finalSummary : sectionAnalysis(n),
					}),
				providerLatencyMs,
			);
			return promise;
		});

		const startedAt = Date.now();
		const result = generateMultipleChunks(sections(5), 1500, "Use English.");
		await vi.runAllTimersAsync();
		await expect(result).resolves.toMatchObject({ title: "Release plan" });

		const sectionRounds = Math.ceil(5 / 3);
		expect(Date.now() - startedAt).toBe(
			(sectionRounds + 1) * providerLatencyMs,
		);
		expect(generateTextMock).toHaveBeenCalledTimes(6);
	});
});
