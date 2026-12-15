import { z } from "zod";
import desktop from "./desktop";

export {
	DesktopOrganization,
	DesktopStorageIntegrations,
	OrganizationBrandColors,
	OrganizationBrandingPatchBody,
	OrganizationHexColor,
	OrganizationLogoUpdate,
} from "./desktop";

export const NotificationAuthor = z.object({
	id: z.string(),
	name: z.string(),
	avatar: z.string().nullable(),
});

export const NotificationBase = z.object({
	id: z.string(),
	readAt: z.coerce.date().nullable(),
	createdAt: z.coerce.date(),
});
export type NotificationBase = z.infer<typeof NotificationBase>;

const CommentData = z.object({
	id: z.string(),
	content: z.string(),
});

export const Notification = z
	.union([
		z.object({
			type: z.literal("view"),
			videoId: z.string(),
			author: NotificationAuthor,
		}),
		z.object({
			type: z.literal("comment"),
			videoId: z.string(),
			author: NotificationAuthor,
			comment: CommentData,
		}),
		z.object({
			type: z.literal("reaction"),
			videoId: z.string(),
			author: NotificationAuthor,
			comment: CommentData,
		}),
		z.object({
			type: z.literal("reply"),
			videoId: z.string(),
			author: NotificationAuthor,
			comment: CommentData,
		}),
		z.object({
			type: z.literal("anon_view"),
			videoId: z.string(),
			anonName: z.string(),
			location: z.string().nullable(),
		}),
		// z.object({
		//   type: z.literal("mention"),
		//   videoId: z.string(),
		//   author: NotificationAuthor,
		//   comment: z.object({
		//     id: z.string(),
		//     content: z.string(),
		//   }),
		// }),
	])
	.and(NotificationBase);
export type Notification = z.infer<typeof Notification>;

export const contract = {
	desktop,
	video: {
		getTranscribeStatus: {
			method: "GET",
			path: "/video/transcribe/status",
			query: z.object({ videoId: z.string() }),
			responses: {
				200: z.object({
					transcriptionStatus: z
						.custom<"PROCESSING" | "COMPLETE" | "ERROR">()
						.nullable(),
				}),
			},
		},
		delete: {
			method: "DELETE",
			path: "/video/delete",
			query: z.object({ videoId: z.string() }),
			responses: { 200: z.unknown() },
		},
		getAnalytics: {
			method: "GET",
			path: "/video/analytics",
			query: z.object({ videoId: z.string() }),
			responses: {
				200: z.object({ count: z.number() }),
			},
		},
	},
	notifications: {
		get: {
			method: "GET",
			path: "/notifications",
			responses: {
				200: z.object({
					notifications: z.array(Notification),
					count: z.record(z.string(), z.number()),
				}),
			},
		},
	},
};
