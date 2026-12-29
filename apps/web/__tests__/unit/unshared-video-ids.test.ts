import { expect, it } from "vitest";
import { unsharedVideoIds } from "@/lib/unshared-video-ids";

it("keeps owned videos in order and leaves existing shares available for folder updates", () => {
	const owned = ["y", "a", "b", "A", "x"];
	const shared = ["x", "a", "a", "other"];
	expect(unsharedVideoIds(owned, shared)).toEqual(["y", "b", "A"]);
	expect(shared).toEqual(["x", "a", "a", "other"]);
	expect(unsharedVideoIds(owned, owned)).toEqual([]);
	expect(unsharedVideoIds(owned, [])).toEqual(owned);
});
