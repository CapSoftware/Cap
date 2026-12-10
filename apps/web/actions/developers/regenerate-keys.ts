"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { developerApiKeys, developerApps } from "@cap/database/schema";
import type { DeveloperKeyMode } from "@cap/database/types";
import { and, eq, isNull } from "drizzle-orm";
import { revalidatePath } from "next/cache";
import {
	DEVELOPER_KEY_ROTATION_RATE_MESSAGE,
	developerKeyRotationLimited,
} from "@/lib/developer-app-limits";
import { mintDeveloperKeyPair } from "@/lib/developer-keys";
import { canUseInfra } from "@/lib/infra-access";
import { actionFailure } from "@/lib/infra-action-result";

export async function regenerateDeveloperKeys(
	appId: string,
	mode: DeveloperKeyMode = "live",
) {
	if (mode !== "live" && mode !== "test") throw new Error("Unknown key mode");
	const user = await getCurrentUser();
	if (!user || !canUseInfra(user.email)) throw new Error("Unauthorized");

	const [app] = await db()
		.select()
		.from(developerApps)
		.where(
			and(
				eq(developerApps.id, appId),
				eq(developerApps.ownerId, user.id),
				isNull(developerApps.deletedAt),
			),
		)
		.limit(1);

	if (!app) throw new Error("App not found");

	if (await developerKeyRotationLimited(user.id)) {
		return actionFailure(DEVELOPER_KEY_ROTATION_RATE_MESSAGE);
	}

	const keys = await mintDeveloperKeyPair(appId, mode);

	await db().transaction(async (tx) => {
		await tx
			.update(developerApiKeys)
			.set({ revokedAt: new Date() })
			.where(
				and(
					eq(developerApiKeys.appId, appId),
					eq(developerApiKeys.mode, mode),
					isNull(developerApiKeys.revokedAt),
				),
			);

		await tx.insert(developerApiKeys).values(keys.rows);
	});

	revalidatePath("/dashboard/infra", "layout");
	return {
		mode,
		publicKey: keys.publicKey,
		secretKey: keys.secretKey,
	};
}
