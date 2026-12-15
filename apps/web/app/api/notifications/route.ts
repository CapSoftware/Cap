import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { notifications, users } from "@cap/database/schema";
import { Notification as APINotification } from "@cap/web-api-contract";
import type { ImageUpload } from "@cap/web-domain";
import { and, desc, eq, isNotNull, isNull, lt, ne, or } from "drizzle-orm";
import { type NextRequest, NextResponse } from "next/server";
import type { NotificationType } from "@/lib/Notification";
import { resolveImageUrlMap } from "@/lib/resolve-image-urls";
import { runPromise } from "@/lib/server";
import { jsonExtractString } from "@/utils/sql";

export const dynamic = "force-dynamic";

const DEFAULT_LIMIT = 50;
const MAX_LIMIT = 100;

type NotificationCursor = {
	isUnread: boolean;
	createdAt: Date;
	id: string;
};

function parseCursor(raw: string | null): NotificationCursor | null {
	if (!raw) return null;
	const parts = raw.split("|");
	if (parts.length !== 3) return null;
	const [unreadFlag, timestampStr, id] = parts;
	const timestamp = Number(timestampStr);
	if (
		(unreadFlag !== "0" && unreadFlag !== "1") ||
		!Number.isFinite(timestamp) ||
		!id
	) {
		return null;
	}
	return {
		isUnread: unreadFlag === "1",
		createdAt: new Date(timestamp),
		id,
	};
}

function encodeCursor(cursor: NotificationCursor): string {
	return `${cursor.isUnread ? "1" : "0"}|${cursor.createdAt.getTime()}|${cursor.id}`;
}

export async function GET(request?: NextRequest) {
	const currentUser = await getCurrentUser();
	if (!currentUser) {
		return new Response(JSON.stringify({ error: "Unauthorized" }), {
			status: 401,
		});
	}

	try {
		const searchParams = request?.nextUrl.searchParams;
		const parsedLimit = Number(searchParams?.get("limit"));
		const limit =
			Number.isFinite(parsedLimit) && parsedLimit > 0
				? Math.min(Math.floor(parsedLimit), MAX_LIMIT)
				: DEFAULT_LIMIT;
		const cursor = parseCursor(searchParams?.get("cursor") ?? null);

		const baseConditions = [
			eq(notifications.recipientId, currentUser.id),
			eq(notifications.orgId, currentUser.activeOrganizationId),
		];

		if (cursor) {
			const olderThanCursor = or(
				lt(notifications.createdAt, cursor.createdAt),
				and(
					eq(notifications.createdAt, cursor.createdAt),
					lt(notifications.id, cursor.id),
				),
			);
			const cursorCondition = cursor.isUnread
				? or(
						and(isNull(notifications.readAt), olderThanCursor),
						isNotNull(notifications.readAt),
					)
				: and(isNotNull(notifications.readAt), olderThanCursor);
			if (cursorCondition) {
				baseConditions.push(cursorCondition);
			}
		}

		const rows = await db()
			.select({
				notification: {
					id: notifications.id,
					type: notifications.type,
					data: notifications.data,
					readAt: notifications.readAt,
					createdAt: notifications.createdAt,
				},
				author: {
					id: users.id,
					name: users.name,
					avatar: users.image,
				},
			})
			.from(notifications)
			.leftJoin(
				users,
				and(
					ne(notifications.type, "anon_view"),
					eq(jsonExtractString(notifications.data, "authorId"), users.id),
				),
			)
			.where(and(...baseConditions))
			.orderBy(
				desc(isNull(notifications.readAt)),
				desc(notifications.createdAt),
				desc(notifications.id),
			)
			.limit(limit + 1);

		const hasMore = rows.length > limit;
		const notificationsWithAuthors = hasMore ? rows.slice(0, limit) : rows;
		const lastItem = hasMore
			? notificationsWithAuthors[notificationsWithAuthors.length - 1]
			: undefined;
		const nextCursor = lastItem
			? encodeCursor({
					isUnread: lastItem.notification.readAt === null,
					createdAt: lastItem.notification.createdAt,
					id: lastItem.notification.id,
				})
			: null;

		type NotificationCountKey = Exclude<NotificationType, "anon_view">;
		const formattedCountResults: Record<NotificationCountKey, number> = {
			view: 0,
			comment: 0,
			reply: 0,
			reaction: 0,
		};

		const uniqueAvatars = new Set<NonNullable<typeof users.$inferSelect.image>>();
		for (const { notification, author } of notificationsWithAuthors) {
			if (notification.type === "anon_view") {
				formattedCountResults.view += 1;
			} else if (notification.type in formattedCountResults) {
				formattedCountResults[notification.type as NotificationCountKey] += 1;
			}
			if (notification.type !== "anon_view" && author?.avatar) {
				uniqueAvatars.add(author.avatar);
			}
		}

		const resolvedAvatarMap =
			uniqueAvatars.size > 0
				? await resolveImageUrlMap(uniqueAvatars, {
						fallbackNullOnError: true,
					}).pipe(runPromise)
				: new Map<ImageUpload.ImageUrlOrKey, ImageUpload.ImageUrl | null>();

		const formattedNotifications = notificationsWithAuthors
			.map(({ notification, author }) => {
				try {
					if (notification.type === "anon_view") {
						return APINotification.parse({
							id: notification.id,
							type: "anon_view",
							readAt: notification.readAt,
							videoId: notification.data.videoId,
							createdAt: notification.createdAt,
							anonName: notification.data.anonName ?? "Anonymous Viewer",
							location: notification.data.location ?? null,
						});
					}

					if (!author) return null;

					const resolvedAvatar = author.avatar
						? (resolvedAvatarMap.get(author.avatar) ?? null)
						: null;

					return APINotification.parse({
						id: notification.id,
						type: notification.type,
						readAt: notification.readAt,
						videoId: notification.data.videoId,
						createdAt: notification.createdAt,
						data: notification.data,
						comment: notification.data.comment,
						author: {
							id: author.id,
							name: author.name ?? "Unknown",
							avatar: resolvedAvatar,
						},
					});
				} catch (error) {
					console.error("Invalid notification data:", error);
					return null;
				}
			})
			.filter(Boolean);

		return NextResponse.json({
			notifications: formattedNotifications,
			count: formattedCountResults,
			nextCursor,
		});
	} catch (error) {
		console.error("Error fetching notifications:", error);
		return NextResponse.json(
			{ error: "Failed to fetch notifications" },
			{ status: 500 },
		);
	}
}
