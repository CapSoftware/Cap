// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import CustomDomainDialog from "@/app/(org)/dashboard/settings/organization/components/CustomDomainDialog/CustomDomainDialog";

const mocks = vi.hoisted(() => ({
	host: "caps.example.com" as string | null,
	revision: null as string | null,
	check: vi.fn(),
	close: vi.fn(),
	refresh: vi.fn(),
	remove: vi.fn(),
	update: vi.fn(),
}));
vi.mock("@cap/utils", async () => await import("@cap/utils/helpers"));
vi.mock("@cap/ui", async () => ({
	...(await import("../../../../packages/ui/src/components/Dialog")),
	...(await import("../../../../packages/ui/src/components/Button")),
	...(await import("../../../../packages/ui/src/components/input/Input")),
	...(await import("../../../../packages/ui/src/components/LoadingSpinner")),
}));
vi.mock("next/navigation", () => ({
	useRouter: () => ({ refresh: mocks.refresh }),
}));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		user: { isPro: true },
		activeOrganization: {
			organization: {
				id: "org",
				customDomain: mocks.host,
				metadata: mocks.revision
					? { customDomainRevision: mocks.revision }
					: null,
			},
		},
	}),
}));
vi.mock("@/actions/organization/check-domain", () => ({
	checkOrganizationDomain: mocks.check,
}));
vi.mock("@/actions/organization/update-domain", () => ({
	updateDomain: mocks.update,
}));
vi.mock("@/actions/organization/remove-domain", () => ({
	removeOrganizationDomain: mocks.remove,
}));
vi.mock("@/app/(org)/dashboard/_components/Confetti", () => ({
	Confetti: () => null,
}));

function Setup() {
	const [verified, setVerified] = useState(false);
	return (
		<CustomDomainDialog
			open
			onClose={mocks.close}
			isVerified={verified}
			setIsVerified={setVerified}
			setShowUpgradeModal={vi.fn()}
		/>
	);
}

let root: Root;
let container: HTMLDivElement;
let queryClient: QueryClient;

beforeEach(async () => {
	vi.resetAllMocks();
	mocks.host = "caps.example.com";
	mocks.revision = null;
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	queryClient = new QueryClient();
	await act(async () => {
		root.render(
			<QueryClientProvider client={queryClient}>
				<Setup />
			</QueryClientProvider>,
		);
	});
});

afterEach(async () => {
	await act(async () => root.unmount());
	queryClient.clear();
	container.remove();
	vi.unstubAllGlobals();
});

async function enterDomain(value?: string) {
	const input = document.querySelector<HTMLInputElement>(
		'input[placeholder="caps.yourdomain.com"]',
	);
	if (!input) throw new Error("Missing domain input");
	await act(async () => {
		if (value !== undefined) {
			Object.getOwnPropertyDescriptor(
				HTMLInputElement.prototype,
				"value",
			)?.set?.call(input, value);
			input.dispatchEvent(new Event("input", { bubbles: true }));
		}
	});
	await act(async () => {
		input.dispatchEvent(
			new KeyboardEvent("keydown", { key: "Enter", bubbles: true }),
		);
	});
}

async function changeHost(host: string | null) {
	mocks.host = host;
	await act(async () =>
		root.render(
			<QueryClientProvider client={queryClient}>
				<Setup />
			</QueryClientProvider>,
		),
	);
}

describe("custom domain setup", () => {
	it("ignores a pending response after the same name has been attached again", async () => {
		const pending = Promise.withResolvers<{ verified: boolean }>();
		mocks.check.mockReturnValueOnce(pending.promise);
		await enterDomain();
		mocks.revision = "reattached";
		await changeHost("caps.example.com");
		await act(async () => pending.resolve({ verified: true }));
		expect(document.body.textContent).not.toContain("is verified");
		expect(mocks.close).toHaveBeenCalledOnce();
	});
	it("uses the revision returned by removal to attach the replacement", async () => {
		mocks.remove.mockResolvedValueOnce({
			success: true,
			revision: "after-removal",
		});
		mocks.update.mockResolvedValueOnce({ verified: false });
		await enterDomain("new.example.test");
		expect(mocks.update).toHaveBeenCalledWith(
			"new.example.test",
			"org",
			"after-removal",
		);
	});
	it.each(["other.example.test", null])(
		"ignores a delayed verification when the workspace domain becomes %s",
		async (host) => {
			const pending = Promise.withResolvers<{ verified: boolean }>();
			mocks.check.mockReturnValueOnce(pending.promise);
			await enterDomain();
			await changeHost(host);
			await act(async () => pending.resolve({ verified: true }));
			expect(document.body.textContent).not.toContain("is verified");
			expect(mocks.close).toHaveBeenCalledOnce();
		},
	);

	it("closes and refreshes on stale verification with no provider name", async () => {
		mocks.check.mockResolvedValueOnce({ stale: true });
		await enterDomain();
		expect(mocks.close).toHaveBeenCalledOnce();
		expect(mocks.refresh).toHaveBeenCalledOnce();
		expect(document.body.textContent).not.toContain("is verified");
	});

	it("rechecks the existing host without deleting or adding it", async () => {
		mocks.check.mockResolvedValue({ verified: false });
		await enterDomain("https://CAPS.EXAMPLE.COM/");
		expect(mocks.check).toHaveBeenCalledOnce();
		expect(
			document.querySelector('[aria-current="step"]')?.textContent,
		).toContain("Verify");
		expect(mocks.remove).not.toHaveBeenCalled();
		expect(mocks.update).not.toHaveBeenCalled();
	});

	it("sets up a first host without removing anything", async () => {
		mocks.host = null;
		await act(async () => root.render(null));
		await changeHost(null);
		mocks.update.mockResolvedValueOnce({ verified: true });
		await enterDomain("new.example.test");
		expect(mocks.remove).not.toHaveBeenCalled();
		expect(mocks.update.mock.calls[0]?.slice(0, 2)).toEqual([
			"new.example.test",
			"org",
		]);
		expect(document.body.textContent).toContain("new.example.test is verified");
	});

	it("allows intentional replacement including the intermediate empty host", async () => {
		const pending = Promise.withResolvers<{ success: true }>();
		mocks.remove.mockReturnValueOnce(pending.promise);
		mocks.update.mockResolvedValueOnce({ verified: true });
		await enterDomain("new.example.test");
		expect(mocks.update).not.toHaveBeenCalled();
		await changeHost(null);
		await act(async () => pending.resolve({ success: true }));
		await changeHost("new.example.test");
		expect(mocks.remove).toHaveBeenCalledOnce();
		expect(mocks.update.mock.calls[0]?.slice(0, 2)).toEqual([
			"new.example.test",
			"org",
		]);
		expect(mocks.close).not.toHaveBeenCalled();
		expect(document.body.textContent).toContain("new.example.test is verified");
	});

	it("stops replacement after a stale removal", async () => {
		const pending = Promise.withResolvers<{ stale: true }>();
		mocks.remove.mockReturnValueOnce(pending.promise);
		await enterDomain("new.example.test");
		await act(async () => pending.resolve({ stale: true }));
		expect(mocks.update).not.toHaveBeenCalled();
		expect(mocks.close).toHaveBeenCalledOnce();
		expect(mocks.refresh).toHaveBeenCalledOnce();
	});

	it("does not attach the proposed host after another host appears during removal", async () => {
		const pending = Promise.withResolvers<{ success: true }>();
		mocks.remove.mockReturnValueOnce(pending.promise);
		await enterDomain("new.example.test");
		await changeHost("other.example.test");
		await act(async () => pending.resolve({ success: true }));
		expect(mocks.update).not.toHaveBeenCalled();
		expect(mocks.close).toHaveBeenCalledOnce();
	});

	it("discards a stale setup result", async () => {
		mocks.remove.mockResolvedValueOnce({ success: true });
		const pending = Promise.withResolvers<{ stale: true }>();
		mocks.update.mockReturnValueOnce(pending.promise);
		await enterDomain("new.example.test");
		await act(async () => pending.resolve({ stale: true }));
		expect(mocks.close).toHaveBeenCalledOnce();
		expect(mocks.refresh).toHaveBeenCalledOnce();
		expect(document.body.textContent).not.toContain("is verified");
	});

	it("allows going back by button and ignores a late verification after returning to the input", async () => {
		const pending = Promise.withResolvers<{ verified: boolean }>();
		mocks.check.mockReturnValueOnce(pending.promise);
		await enterDomain();
		expect(mocks.check).toHaveBeenCalledOnce();
		expect(
			document.querySelector('[aria-current="step"]')?.textContent,
		).toContain("Verify");
		const back = [...document.querySelectorAll("button")].find(
			(button) => button.textContent === "Domain",
		);
		if (!back) throw new Error("Missing domain step button");
		expect(back.type).toBe("button");
		back.focus();
		expect(document.activeElement).toBe(back);
		await act(async () => back.click());
		await act(async () => pending.resolve({ verified: true }));
		expect(
			document.querySelector('[aria-current="step"]')?.textContent,
		).toContain("Domain");
		expect(document.activeElement).toBe(
			document.querySelector('input[placeholder="caps.yourdomain.com"]'),
		);
		expect(mocks.remove).not.toHaveBeenCalled();
	});

	it("names the verified host and keeps confirmation available until dismissed", async () => {
		mocks.check.mockResolvedValueOnce({
			verified: true,
			status: { name: "caps.example.com" },
		});
		await enterDomain();
		expect(
			document.querySelector('[aria-current="step"]')?.textContent,
		).toContain("Done");
		expect(document.activeElement?.textContent).toBe(
			"caps.example.com is verified",
		);
		const close = [...document.querySelectorAll("button")].find(
			(button) =>
				button.textContent === "Close" &&
				!button.hasAttribute("data-cap-dialog-close"),
		);
		await act(async () => close?.click());
		expect(mocks.close).toHaveBeenCalledOnce();
	});

	it("never confirms a different host returned by a concurrent change", async () => {
		mocks.check.mockResolvedValueOnce({
			verified: true,
			status: { name: "other.example.com" },
		});
		await enterDomain();
		expect(
			document.querySelector('[aria-current="step"]')?.textContent,
		).toContain("Verify");
		expect(document.body.textContent).not.toContain("is verified");
		expect(mocks.refresh).toHaveBeenCalledOnce();
	});
});
