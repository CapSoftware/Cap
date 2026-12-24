import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { untilLoaded } from "@/lib/until-loaded";

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

it("asks again after a failed download, further apart each time", async () => {
	const load = vi
		.fn<() => Promise<string>>()
		.mockRejectedValueOnce(new Error("offline"))
		.mockRejectedValueOnce(new Error("offline"))
		.mockResolvedValue("module");
	const loaded = untilLoaded(load);
	await vi.advanceTimersByTimeAsync(4_999);
	expect(load).toHaveBeenCalledTimes(1);
	await vi.advanceTimersByTimeAsync(1);
	expect(load).toHaveBeenCalledTimes(2);
	await vi.advanceTimersByTimeAsync(9_999);
	expect(load).toHaveBeenCalledTimes(2);
	await vi.advanceTimersByTimeAsync(1);
	await expect(loaded).resolves.toBe("module");
});
