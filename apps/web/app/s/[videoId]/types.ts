import type { videos } from "@cap/database/schema";
import type { SpaceRuleSource, ViewerSettingKey } from "@cap/web-backend";
import type { ImageUpload, Organisation, User, Video } from "@cap/web-domain";
import type { OrganizationSettings } from "@/app/(org)/dashboard/dashboard-data";
import type {
	CallToActionSource,
	ShareCallToAction,
} from "@/lib/share-call-to-action";

export type VideoData = Omit<
	typeof videos.$inferSelect,
	| "ownerId"
	| "archivedAt"
	| "linkExpiresAt"
	| "linkExpiryAction"
	| "linkExpiredAt"
> & {
	owner: VideoOwner;
	linkExpiresAt?: Date | null;
	linkExpiryAction?: Video.LinkExpiryAction | null;
	linkExpiredAt?: Date | null;
	organizationId?: Organisation.OrganisationId;
	sharedOrganizations?: { id: string; name: string }[];
	hasPassword?: boolean;
	hasInheritedPassword?: boolean;
	inheritedPasswordSources?: SpaceRuleSource[];
	inheritedSpaceSettings?: Partial<Record<ViewerSettingKey, SpaceRuleSource[]>>;
	orgSettings?: OrganizationSettings | null;
	videoSettings?: OrganizationSettings | null;
	organizationName?: string | null;
	organizationIconUrl?: ImageUpload.ImageUrl | null;
	shareableLinkIconUrl?: ImageUpload.ImageUrl | null;
	hasActiveUpload?: boolean;
	activeUploadRawFileKey?: string | null;
	ownerIsOverShareLimit?: boolean;
	ownerIsOverDurationLimit?: boolean;
	playbackPending?: boolean;
	callToAction?: ShareCallToAction | null;
	callToActionSource?: CallToActionSource | null;
	workspaceCallToAction?: ShareCallToAction | null;
};

export type VideoOwner = {
	id: User.UserId;
	isPro: boolean;
	name?: string | null;
	image?: ImageUpload.ImageUrl | null;
};

export type { SharePageBranding } from "@/lib/share-branding";
