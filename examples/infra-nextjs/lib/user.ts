import "server-only";

export async function currentUserId(): Promise<string | null> {
	return process.env.DEMO_USER_ID ?? "demo-user";
}
