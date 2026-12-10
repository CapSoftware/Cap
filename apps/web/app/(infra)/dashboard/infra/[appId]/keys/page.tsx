import {
	getInfraApiKeys,
	infraPageMetadata,
	requireInfraApp,
} from "../../infra-data";
import { ApiKeysClient } from "./api-keys-client";

export const generateMetadata = infraPageMetadata("API keys");

export default async function InfraKeysPage({
	params,
}: {
	params: Promise<{ appId: string }>;
}) {
	const { appId } = await params;
	const { app } = await requireInfraApp(appId);
	const apiKeys = await getInfraApiKeys(app.id);
	const secretKey = (mode: "live" | "test") =>
		apiKeys.find((k) => k.keyType === "secret" && k.mode === mode)?.keyPrefix ??
		null;

	return (
		<ApiKeysClient
			appId={app.id}
			secretKeyPrefix={secretKey("live")}
			testSecretKeyPrefix={secretKey("test")}
		/>
	);
}
