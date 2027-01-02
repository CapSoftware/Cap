import type { VideoMetadata } from "@cap/database/types";

type CapCardMetadataField = "customCreatedAt" | "customThumbnail";

// The `never` fields make passing a full VideoMetadata a type error. Pick alone
// would accept it, because extra properties are allowed on non-literal values.
export type CapCardMetadata = Pick<VideoMetadata, CapCardMetadataField> & {
	[Field in Exclude<keyof VideoMetadata, CapCardMetadataField>]?: never;
};

export function toCapCardMetadata(
	metadata: VideoMetadata | null,
): CapCardMetadata | undefined {
	if (!metadata) return undefined;
	const { customCreatedAt, customThumbnail } = metadata;
	return {
		...(customCreatedAt ? { customCreatedAt } : {}),
		...(customThumbnail ? { customThumbnail } : {}),
	};
}
