// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { toast } from "sonner";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { useMediaPermission } from "@/app/(org)/dashboard/caps/components/web-recorder-dialog/useMediaPermission";

vi.mock("sonner", () => ({ toast: { error: vi.fn() } }));

let root: Root;
let permission: ReturnType<typeof useMediaPermission>;

function Harness({ kind }: { kind: "camera" | "microphone" }) {
	permission = useMediaPermission(kind, true);
	return null;
}

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	root = createRoot(document.createElement("div"));
});

afterEach(() => {
	act(() => root.unmount());
	vi.unstubAllGlobals();
});

it.each(["camera", "microphone"] as const)(
	"explains why %s access is unavailable when the browser has no capture API",
	async (kind) => {
		vi.stubGlobal("navigator", {});
		await act(async () => root.render(<Harness kind={kind} />));
		await act(async () => {
			expect(await permission.requestPermission()).toBe(false);
		});
		expect(toast.error).toHaveBeenCalledExactlyOnceWith(
			expect.stringContaining(`access your ${kind}`),
		);
		expect(permission.state).toBe("unsupported");
	},
);

it("names a blocked microphone and releases the temporary stream after a successful retry", async () => {
	const stop = vi.fn();
	const getUserMedia = vi
		.fn()
		.mockRejectedValueOnce(new DOMException("Denied", "NotAllowedError"))
		.mockResolvedValueOnce({ getTracks: () => [{ stop }] });
	vi.stubGlobal("navigator", { mediaDevices: { getUserMedia } });
	await act(async () => root.render(<Harness kind="microphone" />));
	await act(async () => {
		expect(await permission.requestPermission()).toBe(false);
	});
	expect(permission.state).toBe("denied");
	expect(toast.error).toHaveBeenCalledExactlyOnceWith(
		expect.stringContaining("Allow microphone access"),
	);
	await act(async () => {
		expect(await permission.requestPermission()).toBe(true);
	});
	expect(getUserMedia).toHaveBeenCalledTimes(2);
	expect(getUserMedia).toHaveBeenCalledWith({ audio: true, video: false });
	expect(stop).toHaveBeenCalledOnce();
	expect(toast.error).toHaveBeenCalledOnce();
});
