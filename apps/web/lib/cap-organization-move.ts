export type CapStorageOwnership = {
	ownerId: string;
	bucketId: string | null;
	bucketOwnerId: string | null;
	bucketOrganizationId: string | null;
	storageIntegrationId: string | null;
	storageIntegrationOwnerId: string | null;
	storageIntegrationOrganizationId: string | null;
};

export const CAP_ORGANIZATION_MOVE_UPLOADING_REASON =
	"Wait for this Cap to finish uploading and processing";

export const CAP_ORGANIZATION_MOVE_STORAGE_REASON =
	"This Cap is stored in its organization's own storage, so it can't leave that organization";

function storageFollowsCap({
	capOwnerId,
	holderOwnerId,
	holderOrganizationId,
	targetOrganizationId,
}: {
	capOwnerId: string;
	holderOwnerId: string;
	holderOrganizationId: string | null;
	targetOrganizationId: string;
}) {
	if (holderOrganizationId)
		return holderOrganizationId === targetOrganizationId;
	return holderOwnerId === capOwnerId;
}

export function getCapStorageMoveBlockReason(
	storage: CapStorageOwnership,
	targetOrganizationId: string,
): string | null {
	if (storage.bucketId && storage.storageIntegrationId) {
		return "This Cap has conflicting storage assignments";
	}

	const holder = storage.storageIntegrationId
		? {
				ownerId: storage.storageIntegrationOwnerId,
				organizationId: storage.storageIntegrationOrganizationId,
			}
		: storage.bucketId
			? {
					ownerId: storage.bucketOwnerId,
					organizationId: storage.bucketOrganizationId,
				}
			: null;

	if (!holder) return null;
	if (!holder.ownerId) return "This Cap's storage is missing";

	return storageFollowsCap({
		capOwnerId: storage.ownerId,
		holderOwnerId: holder.ownerId,
		holderOrganizationId: holder.organizationId,
		targetOrganizationId,
	})
		? null
		: CAP_ORGANIZATION_MOVE_STORAGE_REASON;
}

export function getCapOrganizationMoveBlockReason({
	sourceOrganizationId,
	targetOrganizationId,
	hasActiveUpload,
	storage,
}: {
	sourceOrganizationId: string;
	targetOrganizationId: string;
	hasActiveUpload: boolean;
	storage: CapStorageOwnership;
}): string | null {
	if (sourceOrganizationId === targetOrganizationId) {
		return "This Cap is already in this organization";
	}
	if (hasActiveUpload) return CAP_ORGANIZATION_MOVE_UPLOADING_REASON;
	return getCapStorageMoveBlockReason(storage, targetOrganizationId);
}
