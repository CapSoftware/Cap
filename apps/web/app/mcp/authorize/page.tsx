import { getCurrentUser } from "@cap/database/auth/session";
import { Logo } from "@cap/ui";
import { redirect } from "next/navigation";
import {
	MCP_AUTHORIZATION_PARAMS,
	validateMcpAuthorizationRequest,
} from "@/lib/mcp-auth";
import { requestedMcpPermissions } from "@/lib/mcp-scopes";
import { authorizeMcpClient } from "./actions";

export const dynamic = "force-dynamic";

type SearchParams = Record<string, string | string[] | undefined>;

export default async function McpAuthorizePage(props: {
	searchParams: Promise<SearchParams>;
}) {
	const searchParams = await props.searchParams;
	const params = new URLSearchParams();
	for (const key of MCP_AUTHORIZATION_PARAMS) {
		const value = searchParams[key];
		if (typeof value === "string") params.set(key, value);
	}
	const request = await validateMcpAuthorizationRequest(params);
	if (!request) {
		return (
			<main className="flex min-h-screen items-center justify-center bg-gray-2 px-6">
				<section className="w-full max-w-md rounded-2xl border border-gray-4 bg-white p-8 shadow-sm">
					<Logo className="mb-8 h-8 w-auto" />
					<h1 className="text-xl font-semibold text-gray-12">
						Invalid connection request
					</h1>
					<p className="mt-3 text-sm leading-6 text-gray-10">
						Return to your agent and try connecting Cap again.
					</p>
				</section>
			</main>
		);
	}
	const user = await getCurrentUser();
	if (!user)
		redirect(
			`/login?next=${encodeURIComponent(`/mcp/authorize?${params.toString()}`)}`,
		);
	return (
		<main className="flex min-h-screen items-center justify-center bg-gray-2 px-6">
			<section className="w-full min-w-0 max-w-md rounded-2xl border border-gray-4 bg-white p-8 shadow-sm [overflow-wrap:anywhere]">
				<Logo className="mb-8 h-8 w-auto" />
				<h1 className="text-xl font-semibold text-gray-12">
					Connect {request.clientName} to Cap
				</h1>
				<p className="mt-3 text-sm leading-6 text-gray-10">
					Choose what this app can do in your Cap account. It can never change
					billing or see passwords and keys.
				</p>
				<form action={authorizeMcpClient} className="mt-6 space-y-3">
					{Array.from(params.entries()).map(([key, value]) => (
						<input key={key} name={key} type="hidden" value={value} />
					))}
					<fieldset className="space-y-2 pb-3">
						<legend className="sr-only">Permissions</legend>
						{requestedMcpPermissions(request.scopes).map((permission) => (
							<label
								key={permission.id}
								className="flex items-start gap-3 rounded-lg border border-gray-4 px-3 py-2.5 text-sm text-gray-12"
							>
								<input
									className="mt-0.5"
									defaultChecked={permission.checked}
									disabled={permission.fixed}
									name="grant"
									type="checkbox"
									value={permission.id}
								/>
								<span>{permission.label}</span>
							</label>
						))}
					</fieldset>
					<p className="text-xs text-gray-9">Signed in as {user.email}</p>
					{request.clientHost && (
						<p className="text-xs text-gray-9">
							App details published by {request.clientHost}.
						</p>
					)}
					<p className="pb-3 text-xs text-gray-9">
						After approval, you will return to{" "}
						{new URL(request.redirectUri).host || request.redirectUri}.
					</p>
					<button
						className="w-full rounded-lg bg-blue-9 px-4 py-3 text-sm font-medium text-white"
						name="decision"
						type="submit"
						value="approve"
					>
						Authorize
					</button>
					<button
						className="w-full rounded-lg border border-gray-5 px-4 py-3 text-sm font-medium text-gray-11"
						name="decision"
						type="submit"
						value="deny"
					>
						Cancel
					</button>
				</form>
			</section>
		</main>
	);
}
