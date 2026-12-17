import { afterEach, expect, it, vi } from "vitest";

afterEach(() => {
	vi.unstubAllGlobals();
	vi.resetModules();
});

async function bootstrap(url: string) {
	const tab = Object.assign(new EventTarget(), { location: new URL(url) });
	const runtime = {
		id: "test-extension",
		getURL: vi.fn(() => "content/overlay.js"),
		onMessage: { addListener: vi.fn() },
		sendMessage: vi.fn(),
	};
	const setAttribute = vi.fn();
	vi.stubGlobal("__capExtensionContentBootstrap", undefined);
	vi.stubGlobal("window", tab);
	vi.stubGlobal("document", { documentElement: { setAttribute } });
	vi.stubGlobal("chrome", {
		runtime,
		storage: { session: { get: vi.fn() }, onChanged: { addListener: vi.fn() } },
	});
	const probe = () =>
		!tab.dispatchEvent(
			new Event("cap-chrome-extension-probe", { cancelable: true }),
		);
	const ready = vi.fn(probe);
	tab.addEventListener("cap-chrome-extension-ready", ready);
	await import("./bootstrap");
	return { tab, runtime, setAttribute, probe, ready };
}

it("answers before ready without waking the worker or starting a recording", async () => {
	const { tab, runtime, setAttribute, probe, ready } = await bootstrap(
		"https://cap.so/dashboard",
	);
	expect(setAttribute).toHaveBeenCalledWith(
		"data-cap-chrome-extension-installed",
		"true",
	);
	expect(ready).toHaveReturnedWith(true);
	expect(probe()).toBe(true);
	expect(runtime.sendMessage).not.toHaveBeenCalled();
	tab.dispatchEvent(new Event("cap-chrome-extension-open"));
	expect(runtime.sendMessage).toHaveBeenCalledWith(
		{ target: "service-worker", type: "open-recorder-panel" },
		expect.any(Function),
	);
	runtime.id = "";
	expect(probe()).toBe(false);
	tab.dispatchEvent(new Event("cap-chrome-extension-open"));
	expect(runtime.sendMessage).toHaveBeenCalledTimes(1);
});

it("keeps the bridge private to Cap origins", async () => {
	const { tab, runtime, setAttribute, probe, ready } = await bootstrap(
		"https://cap.so.example.org/",
	);
	expect(setAttribute).not.toHaveBeenCalled();
	expect(ready).not.toHaveBeenCalled();
	expect(probe()).toBe(false);
	tab.dispatchEvent(new Event("cap-chrome-extension-open"));
	expect(runtime.sendMessage).not.toHaveBeenCalled();
});
