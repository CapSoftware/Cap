import { expect, it } from "vitest";
import { selectUserSpaces } from "@/app/(org)/dashboard/user-spaces";

it("keeps space order and only uses the current user's roles in each organization", () => {
	const a = { organizationId: "a", id: 1 };
	const b = { organizationId: "b", id: 2 };
	const c = { organizationId: "c", id: 3 };
	const d = { organizationId: "b", id: 4 };
	const memberships = [
		{ organizationId: "a", userId: "other", role: "member" },
		{ organizationId: "c", userId: "other", role: "member" },
		{ organizationId: "a", userId: "me", role: "admin" },
		{ organizationId: "b", userId: "me", role: "member" },
		{ organizationId: "b", userId: "me", role: "admin" },
	];
	expect(selectUserSpaces([b, c, a, d], memberships, "me")).toEqual({
		userSpaces: [b, a, d],
		sharedSpaces: [b, d],
	});
});

it("distinguishes unloaded spaces from an empty membership list", () => {
	expect(selectUserSpaces(null, undefined, "me")).toEqual({
		userSpaces: null,
		sharedSpaces: null,
	});
	expect(selectUserSpaces([{ organizationId: "a" }], undefined, "me")).toEqual({
		userSpaces: [],
		sharedSpaces: [],
	});
});
