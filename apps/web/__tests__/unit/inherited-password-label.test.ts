import { expect, it } from "vitest";
import { inheritedPasswordLabelFor } from "@/lib/inherited-password-label";

it("counts selected protected spaces once and prefers the inherited name", () => {
	const a = { id: "a", name: "A", hasPassword: true };
	const b = { id: "b", name: "B", hasPassword: true };
	const c = { id: "c", name: "C", hasPassword: false };
	const label = (...ids: string[]) =>
		inheritedPasswordLabelFor(
			new Set(ids),
			[{ id: "a", name: "Original" }],
			[a, c],
			[a, b, c],
		);
	expect(label("c")).toBeNull();
	expect(label("a", "c")).toBe("Required by Original");
	expect(label("b")).toBe("Required by B");
	expect(label("a", "b")).toBe("Required by 2 spaces");
});
