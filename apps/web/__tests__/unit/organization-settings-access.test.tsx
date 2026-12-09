// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { SettingsNav } from "@/app/(org)/dashboard/settings/organization/_components/SettingsNav";
import DeleteOrgDialog from "@/app/(org)/dashboard/settings/organization/components/DeleteOrgDialog";
import { InviteDialog } from "@/app/(org)/dashboard/settings/organization/components/InviteDialog";
import { MembersCard } from "@/app/(org)/dashboard/settings/organization/components/MembersCard";

const fixtures = vi.hoisted(() => ({
	path: "/dashboard/settings/organization",
	addresses: ["northwind.example", "contoso.example"].map(
		(domain) => `alexandra.montgomery+design@${domain}`,
	),
	send: vi.fn(),
	revoke: vi.fn(),
}));

vi.mock("@cap/env", () => ({ buildEnv: { NEXT_PUBLIC_IS_CAP: true } }));
vi.mock("@cap/utils", async () => await import("@cap/utils/helpers"));
vi.mock("@cap/ui", async () => ({
	...(await import("../../../../packages/ui/src/components/Avatar")),
	...(await import("../../../../packages/ui/src/components/Button")),
	...(await import("../../../../packages/ui/src/components/Dialog")),
	...(await import("../../../../packages/ui/src/components/Select")),
	...(await import("../../../../packages/ui/src/components/Switch")),
	...(await import("../../../../packages/ui/src/components/input/Input")),
}));
vi.mock("next/navigation", () => ({
	usePathname: () => fixtures.path,
	useRouter: () => ({ refresh: vi.fn() }),
}));
vi.mock("@/actions/organization/send-invites", () => ({
	sendOrganizationInvites: fixtures.send,
}));
vi.mock("@/actions/organization/remove-invite", () => ({
	removeOrganizationInvite: fixtures.revoke,
}));
vi.mock("@/actions/organization/remove-member", () => ({}));
vi.mock("@/actions/organization/update-member-role", () => ({}));
vi.mock("@/actions/organization/toggle-pro-seat", () => ({}));
vi.mock("@/lib/EffectRuntime", () => ({
	useRpcClient: () => ({}),
	useEffectMutation: () => ({ isPending: false }),
}));
vi.mock(
	"@/app/(org)/dashboard/settings/organization/components/SeatManagementCard",
	() => ({ SeatManagementCard: () => null }),
);
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		user: { id: "owner" },
		activeOrganization: {
			organization: { id: "team", ownerId: "owner", name: "Northwind" },
			members: [
				{
					id: "membership",
					userId: "member",
					role: "member",
					user: {
						id: "member",
						name: "Jo",
						lastName: "Smith",
						email: "jo.smith@northwind.example",
					},
					createdAt: new Date(0),
				},
			],
			invites: fixtures.addresses.map((invitedEmail, id) => ({
				id: String(id),
				invitedEmail,
				createdAt: new Date(id),
				role: "member",
			})),
		},
	}),
}));

let root: Root;
let host: HTMLDivElement;
let client: QueryClient;

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	host = document.createElement("div");
	document.body.append(host);
	root = createRoot(host);
	client = new QueryClient();
});

afterEach(async () => {
	await act(async () => root.unmount());
	host.remove();
	client.clear();
	vi.unstubAllGlobals();
});

async function render(child: ReactElement) {
	await act(async () => {
		root.render(
			<QueryClientProvider client={client}>{child}</QueryClientProvider>,
		);
	});
}

function element<T extends HTMLElement = HTMLElement>(selector: string) {
	const match = document.querySelector<T>(selector);
	if (!match) throw new Error(`Missing ${selector}`);
	return match;
}

async function enterText(value: string) {
	const input = element<HTMLInputElement>('[role="dialog"] input');
	await act(async () => {
		Object.getOwnPropertyDescriptor(
			HTMLInputElement.prototype,
			"value",
		)?.set?.call(input, value);
		input.dispatchEvent(new Event("input", { bubbles: true }));
	});
	return input;
}

function dialogDescription() {
	const id = element('[role="dialog"]').getAttribute("aria-describedby");
	if (!id) throw new Error("Expected a dialog description");
	return document.getElementById(id)?.textContent;
}

it("keeps all ten people paired with their role and submits a change only for the chosen address", async () => {
	const emails = Array.from(
		{ length: 10 },
		(_, i) => `recipient${i}@example.com`,
	);
	fixtures.send.mockResolvedValue({
		addedEmails: [],
		pendingEmails: [],
		skippedEmails: [],
		failedEmails: [],
	});
	await render(<InviteDialog isOpen setIsOpen={vi.fn()} />);
	const input = await enterText(emails.join(", "));
	await act(async () => {
		input.dispatchEvent(
			new KeyboardEvent("keydown", { key: "Enter", bubbles: true }),
		);
	});
	const list = element('ul[aria-label="People to invite"]');
	expect(list.children).toHaveLength(emails.length);
	for (const [index, email] of emails.entries()) {
		const row = list.children[index];
		expect(row?.textContent).toContain(email);
		expect(
			row?.querySelector('[role="combobox"]')?.getAttribute("aria-label"),
		).toBe(`Role for ${email}`);
		expect(row?.querySelector(`[aria-label="Remove ${email}"]`)).toBeTruthy();
	}
	const last = element(`[aria-label="Role for ${emails.at(-1)}"]`);
	await act(async () => {
		last.dispatchEvent(
			new KeyboardEvent("keydown", { key: "a", bubbles: true }),
		);
	});
	expect(last.textContent).toBe("Admin");
	const send = element('[data-invite-submit="true"]');
	expect(list.contains(send)).toBe(false);
	await act(async () => send.click());
	expect(fixtures.send).toHaveBeenCalledWith(
		emails.map((email) => ({
			email,
			role: email === emails.at(-1) ? "admin" : "member",
		})),
		"team",
		"member",
		{ sendEmailNotifications: true },
	);
});

it.each(fixtures.addresses)(
	"identifies and revokes only the invitation for %s",
	async (email) => {
		await render(<MembersCard setIsInviteDialogOpen={vi.fn()} />);
		await act(async () =>
			element(`[aria-label="Revoke invite for ${email}"]`).click(),
		);
		expect(element("[data-cap-dialog-title]").textContent).toBe(
			"Revoke invite?",
		);
		expect(dialogDescription()).toContain(email);
		expect(dialogDescription()).not.toContain(
			fixtures.addresses.find((address) => address !== email),
		);
		const revoke = Array.from(document.querySelectorAll("button")).find(
			(button) => button.textContent === "Revoke",
		);
		if (!revoke) throw new Error("Missing revoke button");
		await act(async () => revoke.click());
		expect(fixtures.revoke).toHaveBeenCalledExactlyOnceWith(
			String(fixtures.addresses.indexOf(email)),
			"team",
		);
	},
);

it("identifies a member by both name and email before removing access", async () => {
	await render(<MembersCard setIsInviteDialogOpen={vi.fn()} />);
	await act(async () => element('[aria-label="Remove Jo Smith"]').click());
	expect(element("[data-cap-dialog-title]").textContent).toBe(
		"Remove Jo Smith?",
	);
	expect(dialogDescription()).toContain("jo.smith@northwind.example");
	expect(dialogDescription()).toContain("lose access to Northwind");
});

it("names the organization, explains what survives deletion and still requires an exact match", async () => {
	await render(<DeleteOrgDialog open onOpenChange={vi.fn()} />);
	expect(element("[data-cap-dialog-title]").textContent).toBe(
		"Delete Northwind?",
	);
	const description = dialogDescription();
	expect(description).toContain("including private ones");
	expect(description).toContain("keep their Cap accounts");
	expect(description).toContain("Files in your own storage stay");
	expect(description).toContain("signed out on all your devices");
	const submit = element<HTMLButtonElement>('button[type="submit"]');
	await enterText("North");
	expect(submit.disabled).toBe(true);
	await enterText("Northwind");
	expect(submit.disabled).toBe(false);
});

it("fades only the edges that have more settings to reveal", async () => {
	let resize = () => {};
	vi.stubGlobal(
		"ResizeObserver",
		class {
			constructor(callback: () => void) {
				resize = callback;
			}
			observe() {}
			disconnect() {}
		},
	);
	await render(<SettingsNav />);
	const strip = element('nav[aria-label="Organization settings"] > div');
	Object.defineProperties(strip, {
		clientWidth: { value: 320, configurable: true },
		scrollWidth: { value: 600 },
	});
	const fades = (offset: number) => {
		strip.scrollLeft = offset;
		strip.dispatchEvent(new Event("scroll"));
		return [
			strip.hasAttribute("data-fade-left"),
			strip.hasAttribute("data-fade-right"),
		];
	};
	expect(fades(0)).toEqual([false, true]);
	expect(fades(110)).toEqual([true, true]);
	expect(fades(279.75)).toEqual([true, false]);
	Object.defineProperty(strip, "clientWidth", { value: 600 });
	resize();
	expect(strip.hasAttribute("data-fade-left")).toBe(false);
	expect(strip.hasAttribute("data-fade-right")).toBe(false);
});
