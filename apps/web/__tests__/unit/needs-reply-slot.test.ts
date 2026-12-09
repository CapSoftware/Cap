import { Context, Effect } from "effect";
import { type ComponentProps, isValidElement } from "react";
import { describe, expect, it, vi } from "vitest";
import type { NeedsReply } from "@/app/(org)/dashboard/caps/components/NeedsReply";
import { NeedsReplySlot } from "@/app/(org)/dashboard/caps/components/NeedsReplySlot";

const mocks = vi.hoisted(() => ({
	query: vi.fn(),
	resolveImageUrl: vi.fn(),
}));

vi.mock("@cap/database", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	const client = drizzle(mocks.query);
	return { db: () => client };
});
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => ({ id: "viewer", activeOrganizationId: "org-1" }),
}));
vi.mock("@cap/web-backend", async () => {
	const { Context } = await import("effect");
	return { ImageUploads: Context.GenericTag("NeedsReplyImages") };
});
vi.mock("@/lib/server", () => ({
	runPromise: <A, E>(effect: Effect.Effect<A, E, unknown>) =>
		effect.pipe(
			Effect.provideService(Context.GenericTag("NeedsReplyImages"), {
				resolveImageUrl: mocks.resolveImageUrl,
			}),
			Effect.runPromise,
		),
}));
vi.mock("@/app/(org)/dashboard/caps/components/NeedsReply", () => ({
	NeedsReply: () => null,
}));

function notification(id: number, hasComment = true) {
	return [
		`notification-${id}`,
		"comment",
		hasComment ? { comment: { id: `comment-${id}`, content: "Nice" } } : {},
		"video",
		"2026-11-01 10:00:00",
		"Author",
		`avatar-${id}`,
		"Roadmap",
	];
}

async function load(rows: unknown[][]) {
	mocks.query.mockResolvedValue({ rows });
	mocks.resolveImageUrl.mockImplementation((url: string) =>
		Effect.succeed(url),
	);
	const slot = await NeedsReplySlot();
	if (!isValidElement<ComponentProps<typeof NeedsReply>>(slot)) {
		throw new Error("Expected reply cards");
	}
	return slot.props;
}

describe("Needs your reply preview", () => {
	it.each([3, 4])(
		"uses one query and at most three avatars for %i results",
		async (count) => {
			const result = await load(
				Array.from({ length: count }, (_, i) => notification(i)),
			);
			expect(mocks.query).toHaveBeenCalledTimes(1);
			expect(mocks.query.mock.calls[0]?.[1].at(-1)).toBe(4);
			expect(result.hasMore).toBe(count > 3);
			expect(result.items.map((item) => item.id)).toEqual([
				"notification-0",
				"notification-1",
				"notification-2",
			]);
			expect(mocks.resolveImageUrl).toHaveBeenCalledTimes(3);
			expect(mocks.resolveImageUrl).not.toHaveBeenCalledWith("avatar-3");
		},
	);

	it("does not use a card slot for a notification with no comment", async () => {
		const result = await load([
			notification(0, false),
			notification(1),
			notification(2),
			notification(3),
		]);
		expect(result.items).toHaveLength(3);
		expect(result.items[2]?.id).toBe("notification-3");
		expect(mocks.resolveImageUrl).not.toHaveBeenCalledWith("avatar-0");
	});
});
