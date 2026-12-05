import { userIsPro } from "@cap/utils";
import { Hono } from "hono";
import { isAiGenerationEnabledForUser } from "@/lib/ai-generation-entitlement";
import {
	DEMO_PLAN_BODY_MAX_BYTES,
	demoPlanRequestSchema,
} from "@/lib/demos/beat-sheet";
import { type DemoModelSelection, planDemo } from "@/lib/demos/plan";
import {
	getMeetingsAiConfig,
	meetingModelChain,
	meetingsAiConfigured,
} from "@/lib/meetings/ai-config";
import { consumeMeetingRequestBudget } from "@/lib/meetings/budgets";
import { providerErrorSummary, readBodyLimited } from "@/lib/meetings/http";
import { getAuth } from "../../utils";

const PLAN_DEADLINE_MS = 120_000;

export const app = new Hono();

const errorResponse = (status: number, body: Record<string, unknown>) =>
	Response.json(body, { status });

app.post("/plan", async (c) => {
	const auth = await getAuth(c);
	if (!auth) return c.text("User not authenticated", 401);
	const user = auth.user;
	const startedAt = Date.now();
	const log = (outcome: string, status: number, extra?: object) =>
		console.log(
			"[demos]",
			JSON.stringify({
				userId: user.id,
				outcome,
				status,
				...extra,
				latencyMs: Date.now() - startedAt,
			}),
		);

	if (!userIsPro(user) || !isAiGenerationEnabledForUser(user)) {
		log("upgrade_required", 402);
		return errorResponse(402, { error: "upgrade_required" });
	}
	if (!meetingsAiConfigured("notes")) {
		log("not_configured", 503);
		return errorResponse(503, { error: "not_configured" });
	}

	const budget = await consumeMeetingRequestBudget(
		"notes",
		user.id,
		c.req.raw.headers,
	);
	if (budget.limited) {
		log("rate_limited", 429);
		return Response.json(
			{ error: "rate_limited", retryAfterSeconds: budget.retryAfterSeconds },
			{
				status: 429,
				headers: { "Retry-After": String(budget.retryAfterSeconds) },
			},
		);
	}

	const body = await readBodyLimited(c.req.raw, DEMO_PLAN_BODY_MAX_BYTES);
	if (!body.ok) {
		const status = body.reason === "too_large" ? 413 : 400;
		log(body.reason, status);
		return errorResponse(status, { error: body.reason });
	}
	let json: unknown;
	try {
		json = JSON.parse(new TextDecoder().decode(body.bytes));
	} catch {
		log("invalid_request", 400);
		return errorResponse(400, { error: "invalid_request" });
	}
	const request = demoPlanRequestSchema.safeParse(json);
	if (!request.success) {
		log("invalid_request", 400);
		return errorResponse(400, { error: "invalid_request" });
	}

	const config = await getMeetingsAiConfig();
	const chain: DemoModelSelection[] = meetingModelChain(config, "notes").map(
		({ label, model, providerOptions }) => ({ label, model, providerOptions }),
	);
	try {
		const planned = await planDemo({
			request: request.data,
			chain,
			abortSignal: AbortSignal.any([
				c.req.raw.signal,
				AbortSignal.timeout(PLAN_DEADLINE_MS),
			]),
		});
		log("ok", 200, {
			model: planned.model,
			moments: request.data.signals.moments.length,
			frames: request.data.frames.length,
			beats: planned.plan.beats.length,
			inputBytes: body.bytes.byteLength,
		});
		return c.json({ plan: planned.plan }, 200, { "Cache-Control": "no-store" });
	} catch (error) {
		log("failed", 502, { error: providerErrorSummary(error) });
		return errorResponse(502, { error: "plan_failed" });
	}
});
