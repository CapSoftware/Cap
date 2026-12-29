import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { untilLoaded } from "@/lib/until-loaded";

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

it("asks again after a failed download, at least once a minute", async () => {
	let online = false;
	const load = vi.fn(async () => {
		if (!online) throw new Error("offline");
		return "module";
	});
	const loaded = untilLoaded(load);
	await vi.advanceTimersByTimeAsync(4_999);
	expect(load).toHaveBeenCalledTimes(1);
	await vi.advanceTimersByTimeAsync(1);
	expect(load).toHaveBeenCalledTimes(2);
	await vi.advanceTimersByTimeAsync(60 * 60_000);
	online = true;
	await vi.advanceTimersByTimeAsync(60_000);
	await expect(loaded).resolves.toBe("module");
});

it("keeps one loop however many ask", async () => {
	const load = vi
		.fn<() => Promise<string>>()
		.mockRejectedValueOnce(new Error("offline"))
		.mockResolvedValue("module");
	const all = [untilLoaded(load), untilLoaded(load)];
	await vi.advanceTimersByTimeAsync(5_000);
	await expect(Promise.all([...all, untilLoaded(load)])).resolves.toEqual([
		"module",
		"module",
		"module",
	]);
	expect(load).toHaveBeenCalledTimes(2);
});
