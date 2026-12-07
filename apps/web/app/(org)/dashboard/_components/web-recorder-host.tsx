"use client";

import dynamic from "next/dynamic";
import { useSyncExternalStore } from "react";

// The recorder is heavy and most visits never open it, so it loads on first
// use. Opening a New Cap menu starts the download so the dialog is ready.
export const loadWebRecorder = () =>
	import("../caps/components/web-recorder-dialog/web-recorder-dialog").then(
		(mod) => mod.WebRecorderDialog,
	);
const WebRecorderDialog = dynamic(loadWebRecorder, { ssr: false });

type RecorderState = { mounted: boolean; open: boolean };

const CLOSED: RecorderState = { mounted: false, open: false };
let state = CLOSED;
const listeners = new Set<() => void>();

const setState = (next: RecorderState) => {
	state = next;
	for (const listener of listeners) listener();
};

const subscribe = (listener: () => void) => {
	listeners.add(listener);
	return () => {
		listeners.delete(listener);
	};
};

export const openWebRecorder = () => setState({ mounted: true, open: true });

const setRecorderOpen = (open: boolean) => setState({ ...state, open });

/**
 * One browser recorder for the whole dashboard. Menus that start a recording
 * can close (the phone drawer does) without taking the recorder with them, and
 * it stays mounted after its dialog closes so an upload keeps its status bar.
 */
export function WebRecorderHost() {
	const { mounted, open } = useSyncExternalStore(
		subscribe,
		() => state,
		() => CLOSED,
	);
	if (!mounted) return null;
	return (
		<WebRecorderDialog
			open={open}
			onOpenChange={setRecorderOpen}
			trigger={null}
		/>
	);
}
