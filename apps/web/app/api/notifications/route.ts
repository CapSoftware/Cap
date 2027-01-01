import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { notifications, users } from "@cap/database/schema";
import { Notification as APINotification } from "@cap/web-api-contract";
import { ImageUploads } from "@cap/web-backend";
import { type ImageUpload, User } from "@cap/web-domain";
import { and, desc, eq, inArray, isNull, sql } from "drizzle-orm";
import { Effect } from "effect";
import { NextResponse } from "next/server";
import type { NotificationType } from "@/lib/Notification";
import { runPromise } from "@/lib/server";

export const dynamic = "force-dynamic";

export async function GET() {
	const currentUser = await getCurrentUser();
	if (!currentUser) {
		return new Response(JSON.stringify({ error: "Unauthorized" }), {
			status: 401,
		});
	}

	try {
		const [notificationRows, countResults] = await Promise.all([
			db()
				.select({
					id: notifications.id,
					type: notifications.type,
					data: notifications.data,
					readAt: notifications.readAt,
					createdAt: notifications.createdAt,
				})
				.from(notifications)
				.where(
					and(
						eq(notifications.recipientId, currentUser.id),
						eq(notifications.orgId, currentUser.activeOrganizationId),
					),
				)
				.orderBy(
					desc(isNull(notifications.readAt)),
					desc(notifications.createdAt),
				),
			db()
				.select({
					type: notifications.type,
					count: sql`COUNT(*)`.as("count"),
				})
				.from(notifications)
				.where(
					and(
						eq(notifications.recipientId, currentUser.id),
						eq(notifications.orgId, currentUser.activeOrganizationId),
					),
				)
				.groupBy(notifications.type),
		]);

		const authorIds: User.UserId[] = [];
		const seenAuthorIds = new Set<string>();
		for (const notification of notificationRows) {
			if (notification.type === "anon_view") continue;
			const authorId = notification.data?.authorId;
			if (
				typeof authorId !== "string" ||
				authorId.length === 0 ||
				seenAuthorIds.has(authorId)
			)
				continue;
			seenAuthorIds.add(authorId);
			authorIds.push(User.UserId.make(authorId));
		}

		const authorById = new Map<
			string,
			{
				id: User.UserId;
				name: string | null;
				avatar: ImageUpload.ImageUrlOrKey | null;
			}
		>();
		if (authorIds.length > 0) {
			const authorRows = await db()
				.select({
					id: users.id,
					name: users.name,
					avatar: users.image,
				})
				.from(users)
				.where(inArray(users.id, authorIds));
			for (const author of authorRows) authorById.set(author.id, author);
		}

		const notificationsWithAuthors = notificationRows.map((notification) => ({
			notification,
			author:
				notification.type === "anon_view"
					? null
					: notification.data?.authorId
						? (authorById.get(notification.data.authorId) ?? null)
						: null,
		}));

		type NotificationCountKey = Exclude<NotificationType, "anon_view">;
		const formattedCountResults: Record<NotificationCountKey, number> = {
			view: 0,
			comment: 0,
			reply: 0,
			reaction: 0,
		};

		for (const { type, count } of countResults) {
			if (type === "anon_view") {
				formattedCountResults.view += Number(count);
			} else if (type in formattedCountResults) {
				formattedCountResults[type as NotificationCountKey] += Number(count);
			}
		}

		const formattedNotifications = await Effect.gen(function* () {
			const imageUploads = yield* ImageUploads;

			const distinctAvatars = [
				...new Set(
					authorIds.flatMap((authorId) => {
						const author = authorById.get(authorId);
						return author?.avatar ? [author.avatar] : [];
					}),
				),
			];
			const resolvedAvatars = yield* Effect.forEach(
				distinctAvatars,
				(avatar) =>
					imageUploads
						.resolveImageUrl(avatar)
						.pipe(Effect.catchAll(() => Effect.succeed(null))),
				{ concurrency: 5 },
			);
			const avatarByKey = new Map(
				distinctAvatars.map((avatar, index) => [
					avatar,
					resolvedAvatars[index] ?? null,
				]),
			);

			return yield* Effect.all(
				notificationsWithAuthors.map(({ notification, author }) =>
					Effect.gen(function* () {
						if (notification.type === "anon_view") {
							return yield* Effect.try({
								try: () =>
									APINotification.parse({
										id: notification.id,
										type: "anon_view",
										readAt: notification.readAt,
										videoId: notification.data.videoId,
										createdAt: notification.createdAt,
										anonName: notification.data.anonName ?? "Anonymous Viewer",
										location: notification.data.location ?? null,
									}),
								catch: (error) => error,
							});
						}

						if (!author) return null;

						const resolvedAvatar = author.avatar
							? (avatarByKey.get(author.avatar) ?? null)
							: null;

						return yield* Effect.try({
							try: () =>
								APINotification.parse({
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
								}),
							catch: (error) => error,
						});
					}).pipe(
						Effect.catchAll((error) => {
							console.error("Invalid notification data:", error);
							return Effect.succeed(null);
						}),
					),
				),
			);
		})
			.pipe(runPromise)
			.then((results) => results.filter(Boolean));

		return NextResponse.json({
			notifications: formattedNotifications,
			count: formattedCountResults,
		});
	} catch (error) {
		console.error("Error fetching notifications:", error);
		return NextResponse.json(
			{ error: "Failed to fetch notifications" },
			{ status: 500 },
		);
	}
}
