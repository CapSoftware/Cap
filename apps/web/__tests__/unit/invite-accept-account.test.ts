// @vitest-environment jsdom

import type { userSelectProps } from "@cap/database/auth/session";
import Cookies from "js-cookie";
import { signOut } from "next-auth/react";
import { act, type ComponentProps, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { toast } from "sonner";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { InviteAccept } from "@/app/(org)/invite/[inviteId]/InviteAccept";

vi.mock("next/navigation", () => ({ useRouter: () => ({ push: vi.fn() }) }));
vi.mock("next-auth/react", () => ({ signOut: vi.fn(async () => {}) }));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));
vi.mock("@cap/ui", () => ({
	Button: (props: ComponentProps<"button">) =>
		createElement("button", { type: "button", ...props }),
	Logo: () => null,
}));

let root: Root;
let host: HTMLDivElement;

const render = (user: typeof userSelectProps | null) =>
	act(async () =>
		root.render(
			createElement(InviteAccept, {
				inviteId: "invite-1",
				organizationName: "Acme",
				inviterName: "Sam",
				user,
			}),
		),
	);
const button = (label: string) =>
	Array.from(host.querySelectorAll("button")).find((element) =>
		element.textContent?.includes(label),
	);
const click = (label: string) => act(async () => button(label)?.click());

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	host = document.createElement("div");
	document.body.append(host);
	root = createRoot(host);
});
afterEach(() => {
	Cookies.remove("cap_onboarding_next", { path: "/" });
	act(() => root.unmount());
	host.remove();
	vi.clearAllMocks();
	vi.unstubAllGlobals();
});

describe("accepting an organization invite", () => {
	it("lets someone on the wrong account sign out and come back to the invite", async () => {
		await render({} as typeof userSelectProps);
		await click("Sign Out");

		expect(signOut).toHaveBeenCalledWith({
			callbackUrl: "/login?next=/invite/invite-1",
		});
	});

	it("says so when signing out fails", async () => {
		vi.mocked(signOut).mockRejectedValueOnce(new TypeError("Failed to fetch"));
		await render({} as typeof userSelectProps);
		await click("Sign Out");

		expect(toast.error).toHaveBeenCalledWith(
			"Couldn't sign you out. Please try again.",
		);
	});

	it.each([
		[
			"the API's reason",
			Response.json({ error: "Invite not found" }, { status: 404 }),
			"Failed to accept invite: Invite not found",
		],
		[
			"a server error page",
			new Response("<html></html>", { status: 500 }),
			"Failed to accept invite. Please try again.",
		],
	])("turns %s into a readable message", async (_, response, message) => {
		vi.stubGlobal("fetch", async () => response);
		await render({} as typeof userSelectProps);
		await click("Accept");

		expect(toast.error).toHaveBeenCalledWith(message);
	});

	it.each(["Accept", "Decline"])(
		"forgets the invite as the page to open after onboarding after %s",
		async (label) => {
			Cookies.set("cap_onboarding_next", "/invite/invite-1", { path: "/" });
			vi.stubGlobal(
				"fetch",
				vi.fn(async () => Response.json({ success: true })),
			);
			await render({} as typeof userSelectProps);
			await click(label);

			expect(Cookies.get("cap_onboarding_next")).toBeUndefined();
		},
	);

	it.each([
		["with a query string", "/invite/invite-1?source=email"],
		["for a duplicate invite the accept removed", "/invite/invite-0"],
	])("forgets a remembered invite page %s", async (_, remembered) => {
		Cookies.set("cap_onboarding_next", remembered, { path: "/" });
		vi.stubGlobal(
			"fetch",
			vi.fn(async () => Response.json({ success: true })),
		);
		await render({} as typeof userSelectProps);
		await click("Accept");

		expect(Cookies.get("cap_onboarding_next")).toBeUndefined();
	});

	it("keeps a different page to open after onboarding", async () => {
		Cookies.set("cap_onboarding_next", "/s/video-1", { path: "/" });
		vi.stubGlobal(
			"fetch",
			vi.fn(async () => Response.json({ success: true })),
		);
		await render({} as typeof userSelectProps);
		await click("Accept");

		expect(Cookies.get("cap_onboarding_next")).toBe("/s/video-1");
	});

	it("offers no sign out to a signed-out visitor", async () => {
		await render(null);

		expect(button("Accept")).toBeDefined();
		expect(button("Sign Out")).toBeUndefined();
	});

	it.each(["Accept", "Decline"])(
		"explains an email mismatch after %s",
		async (label) => {
			vi.stubGlobal(
				"fetch",
				vi.fn(async () =>
					Response.json({ error: "Email mismatch" }, { status: 403 }),
				),
			);
			await render({} as typeof userSelectProps);
			await click(label);

			expect(toast.error).toHaveBeenCalledWith(
				"This invite was sent to a different email address. Sign out, then sign in with that address.",
			);
		},
	);
});
