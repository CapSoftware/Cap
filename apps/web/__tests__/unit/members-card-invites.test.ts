// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { MembersCard } from "@/app/(org)/dashboard/settings/organization/components/MembersCard";

const invite = (id: string, invitedEmail: string, status: string) => ({
	id,
	invitedEmail,
	status,
	role: "member",
});

vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		user: { id: "owner" },
		activeOrganization: {
			organization: { id: "org-1", name: "Team", ownerId: "owner" },
			ownerIsPro: true,
			members: [
				{
					id: "member-1",
					userId: "owner",
					role: "owner",
					createdAt: new Date(0),
					user: { id: "owner", name: "Owner", email: "owner@example.com" },
				},
				{
					id: "member-2",
					userId: "sso",
					role: "member",
					createdAt: new Date(0),
					user: { id: "sso", name: "Joined", email: "sso@example.com" },
				},
			],
			invites: [
				invite("old", "back@example.com", "accepted"),
				invite("new", "back@example.com", "pending"),
				invite("sso", "sso@example.com", "accepted"),
			],
		},
	}),
}));
vi.mock("@/actions/organization/remove-invite", () => ({}));
vi.mock("@/actions/organization/remove-member", () => ({}));
vi.mock("@/actions/organization/toggle-pro-seat", () => ({}));
vi.mock("@/actions/organization/update-member-role", () => ({}));
vi.mock("@/actions/organization/update-seat-quantity", () => ({}));
vi.mock("@cap/env", () => ({ buildEnv: {} }));
vi.mock("next/navigation", () => ({ useRouter: () => ({}) }));
vi.mock("@cap/utils", async () => await import("@cap/utils/helpers"));
vi.mock("@cap/ui", async () => ({
	Avatar: () => null,
	...(await import("../../../../packages/ui/src/components/Button")),
	...(await import("../../../../packages/ui/src/components/Dialog")),
	...(await import("../../../../packages/ui/src/components/Select")),
	...(await import("../../../../packages/ui/src/components/Switch")),
}));

const renderCard = async (check: (container: HTMLElement) => void) => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	const container = document.createElement("div");
	const root = createRoot(container);
	await act(async () =>
		root.render(
			createElement(
				QueryClientProvider,
				{ client: new QueryClient() },
				createElement(MembersCard, { setIsInviteDialogOpen: () => {} }),
			),
		),
	);

	check(container);

	await act(async () => root.unmount());
	vi.unstubAllGlobals();
};

it("lists somebody who was invited again only once", async () => {
	await renderCard((container) => {
		expect(container.textContent).toContain("1 invited");
		expect(container.textContent?.split("back@example.com")).toHaveLength(2);
	});
});

it("does not mark a member whose invite was already accepted as pending", async () => {
	await renderCard((container) => {
		const email = Array.from(container.querySelectorAll("span")).find(
			(span) => span.textContent === "sso@example.com",
		);
		expect(email?.parentElement?.textContent).toContain("Joined");
		expect(email?.parentElement?.textContent).not.toContain("Pending");
	});
});
