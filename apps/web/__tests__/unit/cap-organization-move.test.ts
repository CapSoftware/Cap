import { describe, expect, it } from "vitest";
import {
	CAP_ORGANIZATION_MOVE_STORAGE_REASON,
	CAP_ORGANIZATION_MOVE_UPLOADING_REASON,
	type CapStorageOwnership,
	getCapOrganizationMoveBlockReason,
	getCapStorageMoveBlockReason,
} from "@/lib/cap-organization-move";

const defaultStorage: CapStorageOwnership = {
	ownerId: "owner",
	bucketId: null,
	bucketOwnerId: null,
	bucketOrganizationId: null,
	storageIntegrationId: null,
	storageIntegrationOwnerId: null,
	storageIntegrationOrganizationId: null,
};

describe("getCapStorageMoveBlockReason", () => {
	it("allows a Cap on Cap's own storage", () => {
		expect(getCapStorageMoveBlockReason(defaultStorage, "target")).toBeNull();
	});

	it("allows a Cap in a bucket its owner holds personally", () => {
		expect(
			getCapStorageMoveBlockReason(
				{ ...defaultStorage, bucketId: "bucket", bucketOwnerId: "owner" },
				"target",
			),
		).toBeNull();
	});

	it("keeps a Cap in its organization's bucket in that organization", () => {
		expect(
			getCapStorageMoveBlockReason(
				{
					...defaultStorage,
					bucketId: "bucket",
					bucketOwnerId: "admin",
					bucketOrganizationId: "source",
				},
				"target",
			),
		).toBe(CAP_ORGANIZATION_MOVE_STORAGE_REASON);
	});

	it("allows a Cap into the organization whose bucket holds it", () => {
		expect(
			getCapStorageMoveBlockReason(
				{
					...defaultStorage,
					bucketId: "bucket",
					bucketOwnerId: "admin",
					bucketOrganizationId: "target",
				},
				"target",
			),
		).toBeNull();
	});

	it("keeps a Cap on its organization's Google Drive in that organization", () => {
		expect(
			getCapStorageMoveBlockReason(
				{
					...defaultStorage,
					storageIntegrationId: "drive",
					storageIntegrationOwnerId: "owner",
					storageIntegrationOrganizationId: "source",
				},
				"target",
			),
		).toBe(CAP_ORGANIZATION_MOVE_STORAGE_REASON);
	});

	it("allows a Cap on its owner's personal Google Drive", () => {
		expect(
			getCapStorageMoveBlockReason(
				{
					...defaultStorage,
					storageIntegrationId: "drive",
					storageIntegrationOwnerId: "owner",
				},
				"target",
			),
		).toBeNull();
	});

	it("refuses a personal bucket held by someone else", () => {
		expect(
			getCapStorageMoveBlockReason(
				{ ...defaultStorage, bucketId: "bucket", bucketOwnerId: "other" },
				"target",
			),
		).toBe(CAP_ORGANIZATION_MOVE_STORAGE_REASON);
	});

	it("refuses storage whose record is gone", () => {
		expect(
			getCapStorageMoveBlockReason(
				{ ...defaultStorage, bucketId: "bucket" },
				"target",
			),
		).toBe("This Cap's storage is missing");
	});

	it("refuses a Cap assigned to two storages", () => {
		expect(
			getCapStorageMoveBlockReason(
				{
					...defaultStorage,
					bucketId: "bucket",
					bucketOwnerId: "owner",
					storageIntegrationId: "drive",
					storageIntegrationOwnerId: "owner",
				},
				"target",
			),
		).toBe("This Cap has conflicting storage assignments");
	});
});

describe("getCapOrganizationMoveBlockReason", () => {
	const input = {
		sourceOrganizationId: "source",
		targetOrganizationId: "target",
		hasActiveUpload: false,
		storage: defaultStorage,
	};

	it("allows a finished Cap on default storage", () => {
		expect(getCapOrganizationMoveBlockReason(input)).toBeNull();
	});

	it("refuses the organization the Cap is already in", () => {
		expect(
			getCapOrganizationMoveBlockReason({
				...input,
				targetOrganizationId: "source",
			}),
		).toBe("This Cap is already in this organization");
	});

	it("waits for an upload to finish", () => {
		expect(
			getCapOrganizationMoveBlockReason({ ...input, hasActiveUpload: true }),
		).toBe(CAP_ORGANIZATION_MOVE_UPLOADING_REASON);
	});

	it("passes storage rules through", () => {
		expect(
			getCapOrganizationMoveBlockReason({
				...input,
				storage: {
					...defaultStorage,
					bucketId: "bucket",
					bucketOwnerId: "admin",
					bucketOrganizationId: "source",
				},
			}),
		).toBe(CAP_ORGANIZATION_MOVE_STORAGE_REASON);
	});
});
