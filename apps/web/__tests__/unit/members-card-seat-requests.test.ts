// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { MembersCard } from "@/app/(org)/dashboard/settings/organization/components/MembersCard";

const mocks = vi.hoisted(() => ({
	toggleProSeat: vi.fn(async (..._args: unknown[]) => ({ success: true })),
	removeMember: vi.fn(async (..._args: unknown[]) => ({ success: true })),
	refresh: vi.fn(),
}));

vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		user: { id: "owner" },
		activeOrganization: {
			organization: { id: "org-1", name: "Team", ownerId: "owner" },
			ownerIsPro: true,
			hasActiveProSeatProvider: true,
			inviteQuota: 3,
			members: [
				{
					id: "member-1",
					userId: "owner",
					role: "owner",
					hasProSeat: true,
					createdAt: new Date(0),
					user: { id: "owner", name: "Owner", email: "owner@example.com" },
				},
				{
					id: "member-2",
					userId: "teammate",
					role: "member",
					hasProSeat: true,
					createdAt: new Date(0),
					user: {
						id: "teammate",
						name: "Teammate",
						email: "teammate@example.com",
					},
				},
			],
			invites: [],
		},
	}),
}));
vi.mock("@/actions/organization/remove-invite", () => ({}));
vi.mock("@/actions/organization/remove-member", () => ({
	removeOrganizationMember: mocks.removeMember,
}));
vi.mock("@/actions/organization/toggle-pro-seat", () => ({
	toggleProSeat: mocks.toggleProSeat,
}));
vi.mock("@/actions/organization/update-member-role", () => ({}));
vi.mock("@/actions/organization/update-seat-quantity", () => ({}));
vi.mock(
	"@/app/(org)/dashboard/settings/organization/components/SeatManagementCard",
	() => ({ SeatManagementCard: () => null }),
);
vi.mock("@cap/env", () => ({ buildEnv: { NEXT_PUBLIC_IS_CAP: "true" } }));
vi.mock("next/navigation", () => ({
	useRouter: () => ({ refresh: mocks.refresh }),
}));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));
vi.mock("@cap/utils", async () => await import("@cap/utils/helpers"));
vi.mock("@cap/ui", async () => ({
	Avatar: () => null,
	...(await import("../../../../packages/ui/src/components/Button")),
	...(await import("../../../../packages/ui/src/components/Dialog")),
	...(await import("../../../../packages/ui/src/components/Select")),
	...(await import("../../../../packages/ui/src/components/Switch")),
}));

it("refreshes the seat requests card after a Pro seat changes", async () => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	const client = new QueryClient();
	const invalidated = Promise.withResolvers<unknown>();
	vi.spyOn(client, "invalidateQueries").mockImplementation(async (filters) => {
		invalidated.resolve(filters);
	});
	const container = document.createElement("div");
	document.body.append(container);
	const root = createRoot(container);
	await act(async () =>
		root.render(
			createElement(
				QueryClientProvider,
				{ client },
				createElement(MembersCard, { setIsInviteDialogOpen: () => {} }),
			),
		),
	);

	const toggle = container.querySelector<HTMLButtonElement>(
		'[aria-label="Pro seat for Teammate"]',
	);
	if (!toggle) throw new Error("Missing Pro seat switch");
	expect(toggle.disabled).toBe(false);
	await act(async () => {
		toggle.click();
		await invalidated.promise;
	});

	expect(mocks.toggleProSeat).toHaveBeenCalledWith("member-2", "org-1", false);
	expect(await invalidated.promise).toEqual({
		queryKey: ["seat-requests", "org-1"],
	});

	await act(async () => root.unmount());
	container.remove();
	vi.unstubAllGlobals();
});
