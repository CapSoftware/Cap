// @vitest-environment jsdom

import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { toast } from "sonner";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { OrganizationStorageSettings } from "@/actions/organization/storage";
import { OrganizationStorageIntegrations } from "@/app/(org)/dashboard/settings/organization/integrations/storage-integrations";

type S3ConfigResult = { success: true } | { success: false; error: string };

const mocks = vi.hoisted(() => ({
	refresh: vi.fn(),
	saveOrganizationS3Config: vi.fn(
		async (): Promise<S3ConfigResult> => ({ success: true }),
	),
	testOrganizationS3Config: vi.fn(
		async (): Promise<
			{ success: true } | { success: false; error: string }
		> => ({
			success: true,
		}),
	),
}));

vi.mock("@/actions/organization/storage", () => ({
	connectOrganizationGoogleDrive: vi.fn(),
	disconnectOrganizationGoogleDrive: vi.fn(),
	getOrganizationGoogleDrivePickerToken: vi.fn(),
	listOrganizationGoogleDriveFolders: vi.fn(),
	removeOrganizationS3Config: vi.fn(),
	saveOrganizationS3Config: mocks.saveOrganizationS3Config,
	setOrganizationGoogleDriveLocation: vi.fn(),
	setOrganizationStorageProvider: vi.fn(),
	testOrganizationS3Config: mocks.testOrganizationS3Config,
}));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		user: { isPro: true },
		setUpgradeModalOpen: vi.fn(),
	}),
}));
vi.mock("next/navigation", () => ({
	useRouter: () => ({ refresh: mocks.refresh }),
}));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));
vi.mock("@cap/ui", () => ({
	Button: (props: Record<string, unknown>) =>
		createElement("button", { ...props, type: "button" }),
	Input: (props: Record<string, unknown>) => createElement("input", props),
	Label: (props: Record<string, unknown>) => createElement("label", props),
	Select: () => null,
}));

const settings = (): OrganizationStorageSettings => ({
	organization: { id: "org_1", name: "Org" },
	activeProvider: null,
	googleOAuthClientId: null,
	googlePickerApiKey: null,
	s3: null,
	googleDrive: null,
});

let root: Root;
let container: HTMLDivElement;

const render = (initialSettings: OrganizationStorageSettings) =>
	act(async () => {
		root.render(
			createElement(OrganizationStorageIntegrations, { initialSettings }),
		);
	});

const button = (text: string) =>
	[...container.querySelectorAll("button")].find((element) =>
		element.textContent?.includes(text),
	) as HTMLButtonElement;

const inputs = () => [...container.querySelectorAll("input")];

const type = (input: HTMLInputElement, value: string) => {
	const setValue = Object.getOwnPropertyDescriptor(
		HTMLInputElement.prototype,
		"value",
	)?.set;
	setValue?.call(input, value);
	input.dispatchEvent(new Event("input", { bubbles: true }));
};

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	mocks.testOrganizationS3Config.mockClear();
	mocks.saveOrganizationS3Config.mockClear();
	mocks.refresh.mockReset();
	mocks.refresh.mockImplementation(() => render(settings()));
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.unstubAllGlobals();
});

const values = [
	"AKIATEST",
	"secret",
	"https://r2.example.com",
	"my-bucket",
	"auto",
];

const fillForm = async () => {
	await render(settings());
	await act(async () => button("S3-Compatible Storage").click());
	await act(async () => {
		inputs().forEach((input, index) => {
			type(input, values[index] ?? "");
		});
	});
};

const testConnection = async () => {
	await fillForm();
	await act(async () => button("Test").click());
};

describe("organization S3 storage form", () => {
	it("shows why a connection test failed", async () => {
		mocks.testOrganizationS3Config.mockResolvedValueOnce({
			success: false,
			error: "Invalid Access Key ID",
		});
		await testConnection();

		expect(toast.error).toHaveBeenCalledWith("Invalid Access Key ID");
		expect(toast.success).not.toHaveBeenCalled();
	});

	it("shows why saving was refused", async () => {
		mocks.saveOrganizationS3Config.mockResolvedValueOnce({
			success: false,
			error: "Custom storage endpoints must use https",
		});
		await fillForm();
		await act(async () => button("Save").click());

		expect(mocks.saveOrganizationS3Config).toHaveBeenCalledOnce();
		expect(toast.error).toHaveBeenCalledWith(
			"Custom storage endpoints must use https",
		);
		expect(toast.success).not.toHaveBeenCalled();
	});

	it("keeps unsaved values after a successful connection test", async () => {
		await testConnection();

		expect(mocks.testOrganizationS3Config).toHaveBeenCalledWith(
			expect.objectContaining({
				accessKeyId: "AKIATEST",
				bucketName: "my-bucket",
			}),
		);
		expect(inputs().map((input) => input.value)).toEqual(values);
	});
});
