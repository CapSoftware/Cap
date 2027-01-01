// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, createElement, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { sendOrganizationInvites } from "@/actions/organization/send-invites";
import { InviteDialog } from "@/app/(org)/dashboard/settings/organization/components/InviteDialog";
import { VerifyOTPForm } from "@/app/(org)/verify-otp/form";

const mocks = vi.hoisted(() => ({
	invites: vi.fn<typeof sendOrganizationInvites>(),
	signIn: vi.fn(),
	refresh: vi.fn(),
	close: vi.fn(),
	toast: {
		error: vi.fn(),
		info: vi.fn(),
		success: vi.fn(),
		warning: vi.fn(),
	},
}));

vi.mock("@/actions/organization/send-invites", () => ({
	sendOrganizationInvites: mocks.invites,
}));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		activeOrganization: { organization: { id: "org-1", name: "Team" } },
	}),
}));
vi.mock("next/navigation", () => ({
	useRouter: () => ({ refresh: mocks.refresh }),
}));
vi.mock("next-auth/react", () => ({ signIn: mocks.signIn }));
vi.mock("sonner", () => ({ toast: mocks.toast }));
vi.mock("@cap/utils", async () => await import("@cap/utils/helpers"));
vi.mock("@cap/ui", async () => ({
	...(await import("../../../../packages/ui/src/components/Button")),
	...(await import("../../../../packages/ui/src/components/Dialog")),
	...(await import("../../../../packages/ui/src/components/Select")),
	...(await import("../../../../packages/ui/src/components/Switch")),
	...(await import("../../../../packages/ui/src/components/input/Input")),
	...(await import("../../../../packages/ui/src/components/icons/LogoBadge")),
}));

let root: Root;
let container: HTMLDivElement;
let queryClient: QueryClient;

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	mocks.invites.mockReset();
	mocks.signIn.mockResolvedValue({ ok: true });
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	queryClient = new QueryClient({
		defaultOptions: { mutations: { retry: false } },
	});
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	queryClient.clear();
	vi.unstubAllGlobals();
});

async function render(element: ReactElement) {
	await act(async () => {
		root.render(
			createElement(QueryClientProvider, { client: queryClient }, element),
		);
	});
}

async function clickButton(label: string) {
	const button = Array.from(document.querySelectorAll("button")).find(
		(element) => element.textContent?.trim() === label,
	);
	if (!button) throw new Error(`Missing button: ${label}`);
	await act(async () => {
		button.click();
		await new Promise((resolve) => setTimeout(resolve, 0));
	});
}

describe("verification email delivery messages", () => {
	it.each([false, true])(
		"reports the correct resend destination when email configured is %s",
		async (emailDeliveryConfigured) => {
			await render(
				createElement(VerifyOTPForm, {
					email: "person@example.com",
					emailDeliveryConfigured,
				}),
			);
			expect(container.textContent).toContain(
				emailDeliveryConfigured
					? "We sent a 6-digit code"
					: "was printed to the server logs",
			);
			await clickButton("Didn't receive the code? Resend");
			expect(mocks.signIn).toHaveBeenCalledWith("email", {
				email: "person@example.com",
				redirect: false,
			});
			expect(mocks.toast.success).toHaveBeenCalledExactlyOnceWith(
				emailDeliveryConfigured
					? "A new code has been sent to your email!"
					: "A new code was printed to the server logs",
			);
		},
	);
});

describe("verification page back link", () => {
	it.each([
		[undefined, "/login"],
		["/invite/abc", "/login?next=%2Finvite%2Fabc"],
		[["/invite/abc", "/dashboard"], "/login?next=%2Finvite%2Fabc"],
	])("keeps next %s when going back to sign in", async (next, href) => {
		await render(
			createElement(VerifyOTPForm, {
				email: "person@example.com",
				emailDeliveryConfigured: true,
				next: next as string | undefined,
			}),
		);
		const back = Array.from(document.querySelectorAll("a")).find(
			(link) => link.textContent?.trim() === "Back",
		);
		expect(back?.getAttribute("href")).toBe(href);
	});
});

describe("verification code errors", () => {
	it("retains a code when verification is temporarily limited", async () => {
		const check = vi.fn(async () => new Response(null, { status: 429 }));
		vi.stubGlobal("fetch", check);
		await render(createElement(VerifyOTPForm, { email: "person@example.com" }));
		const first = document.querySelector<HTMLInputElement>("input");
		if (!first) throw new Error("Missing code input");
		const reported = Promise.withResolvers<void>();
		mocks.toast.error.mockImplementationOnce(() => reported.resolve());
		await act(async () => {
			Object.getOwnPropertyDescriptor(
				HTMLInputElement.prototype,
				"value",
			)?.set?.call(first, "123456");
			first.dispatchEvent(new Event("input", { bubbles: true }));
			await reported.promise;
		});
		expect(check).toHaveBeenCalledTimes(1);
		expect(check).toHaveBeenCalledWith(
			expect.stringContaining("/api/auth/callback/email"),
			{ headers: { accept: "application/json" } },
		);
		expect(mocks.toast.error).toHaveBeenCalledWith(
			expect.stringContaining("same code"),
		);
		expect(
			Array.from(
				document.querySelectorAll("input"),
				(input) => input.value,
			).join(""),
		).toBe("123456");
		expect(first.disabled).toBe(false);
	});

	it("shows the longer wait after a limited resend", async () => {
		mocks.signIn.mockResolvedValueOnce({
			ok: false,
			error: "EmailRateLimited",
			status: 429,
		});
		await render(createElement(VerifyOTPForm, { email: "person@example.com" }));
		await clickButton("Didn't receive the code? Resend");
		expect(mocks.toast.error).toHaveBeenCalledWith(
			expect.stringContaining("10 minutes"),
		);
		expect(mocks.toast.success).not.toHaveBeenCalled();
	});

	it("puts the cursor back in the first box after a wrong code", async () => {
		vi.stubGlobal(
			"fetch",
			vi.fn(async () => ({ json: async () => ({}) })),
		);
		await render(
			createElement(VerifyOTPForm, {
				email: "person@example.com",
				emailDeliveryConfigured: true,
			}),
		);
		const first = document.querySelector<HTMLInputElement>("input");
		if (!first) throw new Error("Missing code input");
		const refocused = Promise.withResolvers<void>();
		await act(async () => {
			first.blur();
			first.addEventListener("focus", () => refocused.resolve(), {
				once: true,
			});
			Object.getOwnPropertyDescriptor(
				HTMLInputElement.prototype,
				"value",
			)?.set?.call(first, "123456");
			first.dispatchEvent(new Event("input", { bubbles: true }));
			await refocused.promise;
		});

		expect(mocks.toast.error).toHaveBeenCalledWith(
			"Invalid code. Please try again.",
		);
		expect(document.activeElement).toBe(first);
	});
});

describe("invitation email delivery messages", () => {
	it.each([false, true])(
		"does not claim skipped emails were sent when delivery failures are %s",
		async (hasFailures) => {
			mocks.invites.mockResolvedValue({
				success: true,
				failedEmails: hasFailures ? ["failed@example.com"] : [],
				skippedEmails: ["skipped@example.com"],
				pendingEmails: [],
				addedEmails: [],
				sentEmails: [],
			});
			await render(
				createElement(InviteDialog, { isOpen: true, setIsOpen: mocks.close }),
			);
			const input = document.querySelector<HTMLInputElement>(
				"input[placeholder='name@company.com']",
			);
			if (!input) throw new Error("Missing invitation email input");
			await act(async () => {
				Object.getOwnPropertyDescriptor(
					HTMLInputElement.prototype,
					"value",
				)?.set?.call(
					input,
					hasFailures
						? "skipped@example.com, failed@example.com"
						: "skipped@example.com",
				);
				input.dispatchEvent(new Event("input", { bubbles: true }));
			});
			await clickButton("Send Invites");
			expect(mocks.invites).toHaveBeenCalledOnce();
			expect(mocks.toast.warning).toHaveBeenCalledWith(
				"Invites created but not emailed because email is not configured. Share the invite links with: skipped@example.com",
			);
			if (hasFailures) {
				expect(mocks.toast.warning).toHaveBeenCalledWith(
					"Invite email delivery failed for: failed@example.com",
				);
			}
			expect(mocks.toast.warning).not.toHaveBeenCalledWith(
				expect.stringContaining("Invites sent"),
			);
			expect(mocks.toast.success).not.toHaveBeenCalled();
			expect(mocks.close).toHaveBeenCalledWith(false);
			expect(mocks.refresh).toHaveBeenCalledOnce();
		},
	);

	const inviteByEmail = async (emails: string) => {
		await render(
			createElement(InviteDialog, { isOpen: true, setIsOpen: mocks.close }),
		);
		const input = document.querySelector<HTMLInputElement>(
			"input[placeholder='name@company.com']",
		);
		if (!input) throw new Error("Missing invitation email input");
		await act(async () => {
			Object.getOwnPropertyDescriptor(
				HTMLInputElement.prototype,
				"value",
			)?.set?.call(input, emails);
			input.dispatchEvent(new Event("input", { bubbles: true }));
		});
		await clickButton("Send Invites");
	};

	it.each([
		{
			name: "only the person with a pending invite",
			pendingEmails: ["pending@example.com"],
			sentEmails: [],
			info: "Already invited, so no new email was sent: pending@example.com",
			success: undefined,
		},
		{
			name: "a new person and one with a pending invite",
			pendingEmails: ["pending@example.com"],
			sentEmails: ["new@example.com"],
			info: "Already invited, so no new email was sent: pending@example.com",
			success: "Invites sent successfully",
		},
		{
			name: "only existing members",
			pendingEmails: [],
			sentEmails: [],
			info: undefined,
			success: "Everyone is already a member",
		},
	])(
		"reports only emails that went out when inviting $name",
		async ({ pendingEmails, sentEmails, info, success }) => {
			mocks.invites.mockResolvedValue({
				success: true,
				failedEmails: [],
				skippedEmails: [],
				pendingEmails,
				addedEmails: [],
				sentEmails,
			});
			await inviteByEmail("someone@example.com");
			expect(mocks.toast.info.mock.calls).toEqual(info ? [[info]] : []);
			expect(mocks.toast.success.mock.calls).toEqual(
				success ? [[success]] : [],
			);
			expect(mocks.close).toHaveBeenCalledWith(false);
		},
	);

	const addWithoutEmail = async (emails: string) => {
		await render(
			createElement(InviteDialog, { isOpen: true, setIsOpen: mocks.close }),
		);
		const toggle = document.querySelector<HTMLButtonElement>(
			"button[role='switch']",
		);
		if (!toggle) throw new Error("Missing invite email switch");
		await act(async () => toggle.click());
		const input = document.querySelector<HTMLInputElement>(
			"input[placeholder='name@company.com']",
		);
		if (!input) throw new Error("Missing invitation email input");
		await act(async () => {
			Object.getOwnPropertyDescriptor(
				HTMLInputElement.prototype,
				"value",
			)?.set?.call(input, emails);
			input.dispatchEvent(new Event("input", { bubbles: true }));
		});
		await clickButton("Add Users");
		expect(mocks.invites).toHaveBeenCalledWith(
			expect.any(Array),
			expect.anything(),
			"member",
			{ sendEmailNotifications: false },
		);
	};

	it.each([50, 51])(
		"sends at most 50 invites at once (%i people)",
		async (count) => {
			const emails = Array.from(
				{ length: count },
				(_, index) => `person${index}@example.com`,
			);
			mocks.invites.mockResolvedValue({
				success: true,
				failedEmails: [],
				skippedEmails: [],
				pendingEmails: [],
				addedEmails: [],
				sentEmails: emails,
			});
			await inviteByEmail(emails.join(", "));
			if (count > 50) {
				expect(mocks.invites).not.toHaveBeenCalled();
				expect(mocks.toast.error).toHaveBeenCalledWith(
					"Cannot send more than 50 invites at once",
				);
				expect(mocks.close).not.toHaveBeenCalledWith(false);
				expect(document.body.textContent).toContain(emails[count - 1]);
			} else {
				expect(mocks.invites).toHaveBeenCalledOnce();
				expect(mocks.toast.error).not.toHaveBeenCalled();
			}
		},
	);

	it("reports people added without email even when the dialog is closed meanwhile", async () => {
		const adding =
			Promise.withResolvers<
				Awaited<ReturnType<typeof sendOrganizationInvites>>
			>();
		mocks.invites.mockReturnValue(adding.promise);
		await addWithoutEmail("someone@elsewhere.dev");
		await render(
			createElement(InviteDialog, { isOpen: false, setIsOpen: mocks.close }),
		);
		const closed = Promise.withResolvers<void>();
		mocks.close.mockImplementationOnce(() => closed.resolve());
		await act(async () => {
			adding.resolve({
				success: true,
				failedEmails: [],
				skippedEmails: [],
				pendingEmails: ["someone@elsewhere.dev"],
				addedEmails: [],
				sentEmails: [],
			});
			await closed.promise;
		});
		expect(mocks.toast.info).not.toHaveBeenCalled();
		expect(mocks.toast.success).toHaveBeenCalledExactlyOnceWith(
			"someone@elsewhere.dev join after they sign in and accept the invite.",
		);
	});

	it("says which people still need to accept when adding without email", async () => {
		mocks.invites.mockResolvedValue({
			success: true,
			failedEmails: [],
			skippedEmails: [],
			pendingEmails: ["someone@elsewhere.dev"],
			addedEmails: ["teammate@acme.dev"],
			sentEmails: [],
		});
		await addWithoutEmail("teammate@acme.dev, someone@elsewhere.dev");
		expect(mocks.toast.success).toHaveBeenCalledExactlyOnceWith(
			"1 added. someone@elsewhere.dev join after they sign in and accept the invite.",
		);
		expect(mocks.toast.warning).not.toHaveBeenCalled();
	});

	it("does not count an address with an earlier pending invite as added", async () => {
		mocks.invites.mockResolvedValue({
			success: true,
			failedEmails: [],
			skippedEmails: [],
			pendingEmails: ["pending@elsewhere.dev"],
			addedEmails: [],
			sentEmails: [],
		});
		await addWithoutEmail("pending@elsewhere.dev");
		expect(mocks.toast.success).toHaveBeenCalledExactlyOnceWith(
			"pending@elsewhere.dev join after they sign in and accept the invite.",
		);
		expect(mocks.toast.success).not.toHaveBeenCalledWith(
			expect.stringContaining("added"),
		);
	});

	it("does not count a failed direct add as added", async () => {
		mocks.invites.mockResolvedValue({
			success: true,
			failedEmails: ["failed@acme.dev"],
			skippedEmails: [],
			pendingEmails: ["someone@elsewhere.dev"],
			addedEmails: [],
			sentEmails: [],
		});
		await addWithoutEmail("failed@acme.dev, someone@elsewhere.dev");
		expect(mocks.toast.warning).toHaveBeenCalledExactlyOnceWith(
			"Could not add: failed@acme.dev",
		);
		expect(mocks.toast.success).toHaveBeenCalledExactlyOnceWith(
			"someone@elsewhere.dev join after they sign in and accept the invite.",
		);
	});

	it("says everyone is already a member when nobody was added", async () => {
		mocks.invites.mockResolvedValue({
			success: true,
			failedEmails: [],
			skippedEmails: [],
			pendingEmails: [],
			addedEmails: [],
			sentEmails: [],
		});
		await addWithoutEmail("teammate@acme.dev, member@elsewhere.dev");
		expect(mocks.toast.success).toHaveBeenCalledExactlyOnceWith(
			"Everyone is already a member",
		);
		expect(mocks.toast.warning).not.toHaveBeenCalled();
	});

	it("says users were added when everyone was added directly", async () => {
		mocks.invites.mockResolvedValue({
			success: true,
			failedEmails: [],
			skippedEmails: [],
			pendingEmails: [],
			addedEmails: ["teammate@acme.dev"],
			sentEmails: [],
		});
		await addWithoutEmail("teammate@acme.dev");
		expect(mocks.toast.success).toHaveBeenCalledExactlyOnceWith(
			"Users added successfully",
		);
	});
});
