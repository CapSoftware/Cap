// @vitest-environment jsdom

import { Video } from "@cap/web-domain";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { useExpiryNow } from "hooks/use-expiry-now";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SharingDialog } from "@/app/(org)/dashboard/caps/components/SharingDialog";
import { LinkExpiredState } from "@/app/s/[videoId]/_components/AccessStates";
import { formatExpiryCountdown } from "@/lib/link-expiry";

const mocks = vi.hoisted(() => ({
	share: vi.fn(),
	setExpiry: vi.fn(),
	currentUser: null as { email: string } | null,
	toast: { error: vi.fn(), success: vi.fn(), info: vi.fn(), warning: vi.fn() },
}));

vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_WEB_URL: "https://cap.example" },
	NODE_ENV: "test",
}));
vi.mock("@/actions/caps/share", () => ({ shareCap: mocks.share }));
vi.mock("@/actions/videos/link-expiry", () => ({
	setVideoLinkExpiry: mocks.setExpiry,
}));
vi.mock("@/actions/videos/password", () => ({
	setVideoPassword: vi.fn(),
	removeVideoPassword: vi.fn(),
}));
vi.mock("@/actions/videos/viewer-invites", () => ({
	getVideoViewerGrants: async () => [],
	inviteVideoViewer: vi.fn(),
	revokeVideoViewer: vi.fn(),
}));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => undefined,
}));
vi.mock("@/app/Layout/AuthContext", () => ({
	useCurrentUser: () => mocks.currentUser,
}));
vi.mock("next-auth/react", () => ({ signOut: vi.fn() }));
vi.mock("next/navigation", () => ({
	useRouter: () => ({ refresh: vi.fn() }),
}));
vi.mock("sonner", () => ({ toast: mocks.toast }));
vi.mock("@/utils/public-env", () => ({
	usePublicEnv: () => ({ webUrl: "https://cap.example" }),
}));
vi.mock("@cap/utils", async () => await import("@cap/utils/helpers"));
vi.mock("@cap/ui", async () => ({
	...(await import("../../../../packages/ui/src/components/Button")),
	...(await import("../../../../packages/ui/src/components/Dialog")),
	...(await import("../../../../packages/ui/src/components/Switch")),
	...(await import("../../../../packages/ui/src/components/input/Input")),
	Logo: () => null,
}));

let root: Root;
let container: HTMLDivElement;
let queryClient: QueryClient;

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	mocks.currentUser = null;
	mocks.share.mockReset();
	mocks.share.mockResolvedValue({ success: true });
	mocks.setExpiry.mockReset();
	mocks.setExpiry.mockImplementation(async (input) => ({
		success: true,
		linkExpiresAt: input.expiresAt,
		linkExpiryAction: input.action,
	}));
	mocks.toast.success.mockReset();
	mocks.toast.error.mockReset();
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	queryClient = new QueryClient({
		defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
	});
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	queryClient.clear();
	vi.unstubAllGlobals();
});

async function flush() {
	await act(async () => {
		for (let i = 0; i < 6; i++) {
			await Promise.resolve();
		}
	});
}

async function renderDialog(
	props: Partial<Parameters<typeof SharingDialog>[0]> = {},
) {
	const onLinkExpiryUpdated = vi.fn();
	const onClose = vi.fn();
	await act(async () => {
		root.render(
			createElement(
				QueryClientProvider,
				{ client: queryClient },
				createElement(SharingDialog, {
					isOpen: true,
					onClose,
					capId: Video.VideoId.make("cap-exp-1"),
					capName: "Product Demo",
					sharedSpaces: [],
					onSharingUpdated: vi.fn(),
					onLinkExpiryUpdated,
					isPublic: true,
					...props,
				}),
			),
		);
	});
	await flush();
	return { onLinkExpiryUpdated, onClose };
}

function findAutoExpireSwitch() {
	const switches = Array.from(
		document.querySelectorAll<HTMLButtonElement>('[role="switch"]'),
	);
	return switches.find((el) => {
		const labelledBy = el.getAttribute("aria-labelledby");
		const label = labelledBy ? document.getElementById(labelledBy) : null;
		return label?.textContent?.includes("Auto-expire link");
	});
}

function findButtonByText(text: string) {
	return Array.from(
		document.querySelectorAll<HTMLButtonElement>("button"),
	).find((button) => button.textContent?.trim() === text);
}

function findRadioByLabel(text: string) {
	return Array.from(
		document.querySelectorAll<HTMLInputElement>('input[type="radio"]'),
	).find((radio) => radio.closest("label")?.textContent?.includes(text));
}

describe("SharingDialog auto-expire controls", () => {
	it("enables auto-expire, lets the user pick duration and action, and saves via setVideoLinkExpiry", async () => {
		const { onLinkExpiryUpdated } = await renderDialog({ isPublic: true });

		const expirySwitch = findAutoExpireSwitch();
		expect(expirySwitch).toBeTruthy();

		await act(async () => {
			expirySwitch?.click();
		});
		await flush();

		const oneDayButton = findButtonByText("1d");
		expect(oneDayButton).toBeTruthy();
		await act(async () => {
			oneDayButton?.click();
		});

		const archiveRadio = findRadioByLabel("Archive");
		expect(archiveRadio).toBeTruthy();
		await act(async () => {
			archiveRadio?.click();
		});

		const saveButton = findButtonByText("Save");
		expect(saveButton?.disabled).toBe(false);
		await act(async () => {
			saveButton?.click();
		});
		await flush();

		expect(mocks.share).not.toHaveBeenCalled();
		expect(mocks.setExpiry).toHaveBeenCalledTimes(1);
		expect(mocks.setExpiry.mock.calls[0]?.[0]).toMatchObject({
			videoId: "cap-exp-1",
			action: "archive",
		});
		expect(typeof mocks.setExpiry.mock.calls[0]?.[0].expiresAt).toBe("string");
		expect(onLinkExpiryUpdated).toHaveBeenCalledTimes(1);
	});

	it("disables Make private and defaults to Archive when the Cap is private", async () => {
		await renderDialog({ isPublic: false });

		const expirySwitch = findAutoExpireSwitch();
		await act(async () => {
			expirySwitch?.click();
		});
		await flush();

		const makePrivateRadio = findRadioByLabel("Make private");
		const archiveRadio = findRadioByLabel("Archive");
		expect(makePrivateRadio?.disabled).toBe(true);
		expect(archiveRadio?.checked).toBe(true);
	});

	it("clears an existing saved expiration when toggled off and saved", async () => {
		const future = new Date(Date.now() + 7 * 24 * 60 * 60 * 1000);
		await renderDialog({
			isPublic: true,
			linkExpiresAt: future,
			linkExpiryAction: "delete",
		});

		const expirySwitch = findAutoExpireSwitch();
		expect(expirySwitch?.getAttribute("aria-checked")).toBe("true");

		await act(async () => {
			expirySwitch?.click();
		});
		await flush();

		const saveButton = findButtonByText("Save");
		await act(async () => {
			saveButton?.click();
		});
		await flush();

		expect(mocks.setExpiry).toHaveBeenCalledWith({
			videoId: "cap-exp-1",
			expiresAt: null,
			action: null,
		});
	});

	it("labels the primary button Schedule deletion when scheduling auto-delete", async () => {
		await renderDialog({ isPublic: true });

		const expirySwitch = findAutoExpireSwitch();
		await act(async () => {
			expirySwitch?.click();
		});
		await flush();

		const deleteRadio = findRadioByLabel("Delete");
		await act(async () => {
			deleteRadio?.click();
		});
		await flush();

		expect(findButtonByText("Schedule deletion")).toBeTruthy();
		expect(document.body.textContent).toContain("Cannot be undone");
	});

	it("reverts public sharing when saving link expiration fails on a newly shared Cap", async () => {
		mocks.setExpiry.mockResolvedValueOnce({
			success: false,
			error: "Expiration time must be in the future",
		});
		await renderDialog({ isPublic: false });

		const publicOption = Array.from(
			document.querySelectorAll<HTMLButtonElement>('[role="radio"]'),
		).find((el) => el.textContent?.includes("Anyone with the link"));
		expect(publicOption).toBeTruthy();
		await act(async () => {
			publicOption?.click();
		});
		await flush();

		const expirySwitch = findAutoExpireSwitch();
		await act(async () => {
			expirySwitch?.click();
		});
		await flush();

		const saveButton = findButtonByText("Save");
		await act(async () => {
			saveButton?.click();
		});
		await flush();

		expect(mocks.share).toHaveBeenCalledTimes(2);
		expect(mocks.share.mock.calls[0]?.[0]).toMatchObject({
			capId: "cap-exp-1",
			public: true,
		});
		expect(mocks.share.mock.calls[1]?.[0]).toMatchObject({
			capId: "cap-exp-1",
			public: false,
		});
	});

	it("preserves the existing deadline when reopening a saved schedule and changing only the action", async () => {
		const savedDeadline = new Date(
			Date.now() + 7 * 24 * 60 * 60 * 1000 - 2 * 60 * 1000,
		);
		await renderDialog({
			isPublic: true,
			linkExpiresAt: savedDeadline,
			linkExpiryAction: "private",
		});

		const archiveRadio = findRadioByLabel("Archive");
		expect(archiveRadio).toBeTruthy();
		await act(async () => {
			archiveRadio?.click();
		});
		await flush();

		const saveButton = findButtonByText("Save");
		expect(saveButton?.disabled).toBe(false);
		await act(async () => {
			saveButton?.click();
		});
		await flush();

		expect(mocks.setExpiry).toHaveBeenCalledWith({
			videoId: "cap-exp-1",
			expiresAt: savedDeadline.toISOString(),
			action: "archive",
		});
	});

	it("reverts domain link override when saving link expiration fails on an already-public Cap", async () => {
		mocks.setExpiry.mockResolvedValueOnce({
			success: false,
			error: "Expiration time must be in the future",
		});
		await renderDialog({
			isPublic: true,
			allowedEmailDomain: "northwind.co",
			allowLinkOverride: true,
			linkOpenToAnyone: false,
		});

		const anyoneOption = Array.from(
			document.querySelectorAll<HTMLButtonElement>('[role="radio"]'),
		).find((el) => el.textContent?.includes("Anyone with the link"));
		expect(anyoneOption).toBeTruthy();
		await act(async () => {
			anyoneOption?.click();
		});
		await flush();

		const expirySwitch = findAutoExpireSwitch();
		await act(async () => {
			expirySwitch?.click();
		});
		await flush();

		const saveButton = findButtonByText("Save");
		await act(async () => {
			saveButton?.click();
		});
		await flush();

		expect(mocks.share).toHaveBeenCalledTimes(2);
		expect(mocks.share.mock.calls[0]?.[0]).toMatchObject({
			capId: "cap-exp-1",
			public: true,
			linkAccess: "anyone",
		});
		expect(mocks.share.mock.calls[1]?.[0]).toMatchObject({
			capId: "cap-exp-1",
			public: true,
			linkAccess: "restricted",
		});
	});
});

describe("LinkExpiredState", () => {
	it("renders expired link message for signed-out and signed-in viewers", async () => {
		await act(async () => {
			root.render(
				createElement(LinkExpiredState, {
					videoId: Video.VideoId.make("cap-exp-2"),
				}),
			);
		});
		expect(container.textContent).toContain("This link has expired");
		expect(container.textContent).toContain("Sign in");

		mocks.currentUser = { email: "viewer@cap.so" };
		await act(async () => {
			root.render(
				createElement(LinkExpiredState, {
					videoId: Video.VideoId.make("cap-exp-2"),
				}),
			);
		});
		expect(container.textContent).toContain("viewer@cap.so");
		expect(container.textContent).toContain("Go to my Caps");
	});
});

describe("useExpiryNow live countdown updates", () => {
	it("advances displayed countdowns as time passes without reloading", async () => {
		vi.useFakeTimers();
		try {
			const start = new Date("2026-12-18T12:00:00.000Z");
			vi.setSystemTime(start);
			const deadline = new Date(start.getTime() + 90_000);

			function CountdownProbe() {
				const now = useExpiryNow(true);
				return createElement(
					"span",
					null,
					formatExpiryCountdown(deadline, now),
				);
			}

			await act(async () => {
				root.render(createElement(CountdownProbe));
			});
			expect(container.textContent).toBe("2m");

			await act(async () => {
				vi.advanceTimersByTime(60_000);
			});
			expect(container.textContent).toBe("< 1m");

			await act(async () => {
				vi.advanceTimersByTime(30_000);
			});
			expect(container.textContent).toBe("now");
		} finally {
			vi.useRealTimers();
		}
	});
});
