"use server";

import { getBrowserCredentialSession } from "@cap/database/auth/session";
import { redirect } from "next/navigation";
import {
	createMcpAuthorizationCode,
	MCP_AUTHORIZATION_PARAMS,
	mcpIssuer,
	validateMcpAuthorizationRequest,
} from "@/lib/mcp-auth";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";
import { shouldRefuseTorExit } from "@/lib/tor-exit-gate";

export async function authorizeMcpClient(
	expectedAccountId: string,
	formData: FormData,
) {
	const params = new URLSearchParams();
	for (const key of MCP_AUTHORIZATION_PARAMS) {
		const value = formData.get(key);
		if (typeof value === "string") params.set(key, value);
	}
	const request = await validateMcpAuthorizationRequest(params);
	if (!request) throw new Error("Invalid authorization request");
	const consentPath = `/mcp/authorize?${params.toString()}`;
	const user = await getBrowserCredentialSession();
	if (!user) redirect(`/login?next=${encodeURIComponent(consentPath)}`);
	const decisions = formData.getAll("decision");
	const approved = decisions.length === 1 && decisions[0] === "approve";
	if (approved && user.id !== expectedAccountId) redirect(consentPath);
	if (approved && (await shouldRefuseTorExit("mcp-authorize")))
		redirect("/login?error=SignupBlocked");
	if (
		await isRateLimited(RATE_LIMIT_IDS.AGENT_AUTHORIZATION, {
			key: `mcp-authorization:${user.id}`,
		})
	)
		throw new Error("Too many authorization attempts. Try again later.");
	const callback = new URL(request.redirectUri);
	if (approved) {
		callback.searchParams.set(
			"code",
			await createMcpAuthorizationCode(user, request),
		);
	} else {
		callback.searchParams.set("error", "access_denied");
	}
	if (request.state) callback.searchParams.set("state", request.state);
	callback.searchParams.set("iss", mcpIssuer());
	redirect(callback.toString());
}
