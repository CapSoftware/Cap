"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { nanoId } from "@cap/database/helpers";
import {
	developerApiKeys,
	developerApps,
	developerCreditAccounts,
} from "@cap/database/schema";
import {
	DEVELOPER_APP_LIMIT_MESSAGE,
	DEVELOPER_APP_RATE_MESSAGE,
	developerAppCreationLimited,
	developerAppEnvironment,
	developerAppName,
	reserveDeveloperAppSlot,
} from "@/lib/developer-app-limits";
import { mintDeveloperKeyPair } from "@/lib/developer-keys";
import { canUseInfra } from "@/lib/infra-access";
import { actionFailure } from "@/lib/infra-action-result";
import {
	shouldRefuseTorExit,
	TOR_EXIT_REFUSAL_MESSAGE,
} from "@/lib/tor-exit-gate";

export async function createDeveloperApp(data: {
	name: string;
	environment: "development" | "production";
}) {
	const user = await getCurrentUser();
	if (!user || !canUseInfra(user.email)) throw new Error("Unauthorized");

	const named = developerAppName(data.name);
	if (!named.ok) return actionFailure(named.message);
	const chosen = developerAppEnvironment(data.environment);
	if (!chosen.ok) return actionFailure(chosen.message);
	if (await shouldRefuseTorExit("developer-app")) {
		return actionFailure(TOR_EXIT_REFUSAL_MESSAGE);
	}
	if (await developerAppCreationLimited(user.id)) {
		return actionFailure(DEVELOPER_APP_RATE_MESSAGE);
	}

	const appId = nanoId();
	const [live, test] = await Promise.all([
		mintDeveloperKeyPair(appId, "live"),
		mintDeveloperKeyPair(appId, "test"),
	]);

	const created = await db().transaction(async (tx) => {
		if (!(await reserveDeveloperAppSlot(tx, user.id))) return false;

		await tx.insert(developerApps).values({
			id: appId,
			ownerId: user.id,
			name: named.name,
			environment: chosen.environment,
		});

		await tx.insert(developerApiKeys).values([...live.rows, ...test.rows]);

		await tx.insert(developerCreditAccounts).values({
			id: nanoId(),
			appId,
			ownerId: user.id,
		});
		return true;
	});

	if (!created) return actionFailure(DEVELOPER_APP_LIMIT_MESSAGE);

	return {
		appId,
		publicKey: live.publicKey,
		secretKey: live.secretKey,
		testPublicKey: test.publicKey,
		testSecretKey: test.secretKey,
	};
}
