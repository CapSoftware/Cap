import { afterEach, beforeEach, expect, it, vi } from "vitest";
import {
	RECORDING_STATE_KEY,
	SHARED_UI_STATE_KEY,
} from "../shared/storage-keys";

type MessageListener = Parameters<
	typeof chrome.runtime.onMessage.addListener
>[0];
type StorageListener = Parameters<
	typeof chrome.storage.onChanged.addListener
>[0];
type Session = Record<string, unknown>;

const init = vi.hoisted(() => vi.fn());
vi.mock("./overlay", () => ({ init }));

let message: MessageListener;
let changed: StorageListener;
let page: EventTarget & { visibilityState: DocumentVisibilityState };
let state: Session;
const read = vi.fn((_keys: string[], done: (snapshot: Session) => void) =>
	done(state),
);

const setVisible = (visible: boolean) => {
	page.visibilityState = visible ? "visible" : "hidden";
	page.dispatchEvent(new Event("visibilitychange"));
};

const update = (key: string, value: unknown) => {
	state[key] = value;
	changed({ [key]: { newValue: value } }, "session");
};

beforeEach(() => {
	vi.resetModules();
	vi.clearAllMocks();
	state = {};
	page = Object.assign(new EventTarget(), {
		visibilityState: "visible" as const,
	});
	vi.stubGlobal("__capExtensionContentBootstrap", false);
	vi.stubGlobal("document", page);
	vi.stubGlobal("window", { location: new URL("https://example.test/") });
	vi.stubGlobal("chrome", {
		runtime: {
			getURL: () => "./overlay",
			onMessage: {
				addListener: (listener: MessageListener) => {
					message = listener;
				},
				removeListener: vi.fn(),
			},
		},
		storage: {
			session: { get: read },
			onChanged: {
				addListener: (listener: StorageListener) => {
					changed = listener;
				},
				removeListener: vi.fn(),
			},
		},
	});
});

afterEach(() => vi.unstubAllGlobals());

it("keeps ordinary idle tab switches free of storage reads", async () => {
	await import("./bootstrap");
	setVisible(false);
	setVisible(true);
	expect(read).toHaveBeenCalledTimes(1);
});

it.each([
	[SHARED_UI_STATE_KEY, { panelOpen: true }],
	[RECORDING_STATE_KEY, { status: { phase: "paused" } }],
] as const)(
	"loads %s only when the tab becomes visible",
	async (key, value) => {
		await import("./bootstrap");
		setVisible(false);
		update(key, value);
		update(key, value);
		await vi.dynamicImportSettled();
		expect(init).not.toHaveBeenCalled();
		setVisible(true);
		await vi.dynamicImportSettled();
		expect(init).toHaveBeenCalledExactlyOnceWith([]);
		expect(read).toHaveBeenCalledTimes(2);
	},
);

it("discards a canceled recording and closed panel before switching tabs", async () => {
	await import("./bootstrap");
	setVisible(false);
	update(SHARED_UI_STATE_KEY, { panelOpen: true });
	message(
		{
			type: "recording-status-changed",
			target: "recording-status",
			status: { phase: "creating" },
		},
		{},
		vi.fn(),
	);
	update(SHARED_UI_STATE_KEY, { panelOpen: false });
	update(RECORDING_STATE_KEY, { status: { phase: "idle" } });
	setVisible(true);
	await vi.dynamicImportSettled();
	expect(init).not.toHaveBeenCalled();
});

it("checks the current recording when a background page first appears", async () => {
	setVisible(false);
	state[RECORDING_STATE_KEY] = { status: { phase: "creating" } };
	await import("./bootstrap");
	await vi.dynamicImportSettled();
	expect(init).not.toHaveBeenCalled();
	setVisible(true);
	await vi.dynamicImportSettled();
	expect(init).toHaveBeenCalledExactlyOnceWith([]);
});

it("ignores a late snapshot after the panel closes", async () => {
	await import("./bootstrap");
	setVisible(false);
	update(SHARED_UI_STATE_KEY, { panelOpen: true });
	let resolveRead: ((items: Session) => void) | undefined;
	read.mockImplementationOnce((_keys, done) => {
		resolveRead = done;
	});
	setVisible(true);
	update(SHARED_UI_STATE_KEY, { panelOpen: false });
	expect(resolveRead).toBeDefined();
	resolveRead?.({ [SHARED_UI_STATE_KEY]: { panelOpen: true } });
	await vi.dynamicImportSettled();
	expect(init).not.toHaveBeenCalled();
});

it("delivers a direct prompt in a hidden tab without replaying stale broadcasts", async () => {
	await import("./bootstrap");
	setVisible(false);
	message(
		{
			type: "recording-status-changed",
			target: "recording-status",
			status: { phase: "creating" },
		},
		{},
		vi.fn(),
	);
	const prompt = {
		type: "overlay-confirm",
		requestId: "start",
		variant: "no-mic",
	};
	const acknowledge = vi.fn();
	message(prompt, {}, acknowledge);
	expect(acknowledge).toHaveBeenCalledWith({ ok: true });
	await vi.dynamicImportSettled();
	expect(init).toHaveBeenCalledExactlyOnceWith([prompt]);
	setVisible(true);
	expect(read).toHaveBeenCalledTimes(1);
});

it("queues the camera settings until the overlay listener is ready", async () => {
	let ready!: () => void;
	const mounted = new Promise<void>((resolve) => {
		ready = resolve;
	});
	init.mockReturnValueOnce(mounted);
	await import("./bootstrap");
	const toggle = { type: "overlay-panel-toggle" };
	message(toggle, {}, vi.fn());
	await vi.dynamicImportSettled();
	expect(init).toHaveBeenCalledExactlyOnceWith([toggle]);
	expect(chrome.runtime.onMessage.removeListener).not.toHaveBeenCalled();
	const settings = { type: "overlay-settings", settings: { enabled: true } };
	const acknowledge = vi.fn();
	message(settings, {}, acknowledge);
	expect(acknowledge).toHaveBeenCalledWith({ ok: true });
	expect(init).toHaveBeenCalledExactlyOnceWith([toggle, settings]);
	ready();
	await mounted;
	expect(chrome.runtime.onMessage.removeListener).toHaveBeenCalledWith(message);
});
