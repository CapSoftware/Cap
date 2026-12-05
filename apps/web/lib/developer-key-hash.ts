import { createHmac } from "node:crypto";
import {
	type ServerSecret,
	serverSecrets,
} from "@cap/database/server-secrets";

const hmacHex = (secret: ServerSecret, key: string) =>
	createHmac("sha256", secret).update(key).digest("hex");

export async function hashKey(key: string): Promise<string> {
	return hmacHex(serverSecrets("developer-api-key").sign, key);
}

export async function keyHashCandidates(key: string): Promise<string[]> {
	return serverSecrets("developer-api-key").verify.map((secret) =>
		hmacHex(secret, key),
	);
}
