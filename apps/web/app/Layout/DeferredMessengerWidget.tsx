"use client";

import { usePathname } from "next/navigation";
import {
	type ComponentType,
	useCallback,
	useEffect,
	useRef,
	useState,
} from "react";
import { OPEN_MESSENGER_EVENT } from "./messenger-events";

type IdleWindow = Window & {
	requestIdleCallback?: (
		callback: IdleRequestCallback,
		options?: IdleRequestOptions,
	) => number;
	cancelIdleCallback?: (handle: number) => void;
};

type WidgetComponent = ComponentType<{ openOnMount?: boolean }>;

// Entry flows have their own bottom-row actions, and the chat has nothing to
// offer before there is an account.
const HIDDEN_PATH_PREFIXES = [
	"/onboarding",
	"/login",
	"/signup",
	"/verify-otp",
	"/invite",
];

export function DeferredMessengerWidget() {
	const pathname = usePathname() ?? "";
	const hidden = HIDDEN_PATH_PREFIXES.some(
		(prefix) => pathname === prefix || pathname.startsWith(`${prefix}/`),
	);
	const [Widget, setWidget] = useState<WidgetComponent | null>(null);
	const [openRequested, setOpenRequested] = useState(false);
	const loading = useRef(false);

	const loadWidget = useCallback(() => {
		if (loading.current) return;
		loading.current = true;
		void import("./MessengerWidget").then((module) => {
			setWidget(() => module.MessengerWidget);
		});
	}, []);

	useEffect(() => {
		if (hidden || Widget) return;

		const idleWindow = window as IdleWindow;
		if (idleWindow.requestIdleCallback) {
			const handle = idleWindow.requestIdleCallback(loadWidget, {
				timeout: 4000,
			});
			return () => idleWindow.cancelIdleCallback?.(handle);
		}

		const timeout = window.setTimeout(loadWidget, 2500);
		return () => window.clearTimeout(timeout);
	}, [hidden, Widget, loadWidget]);

	// A request to open before the chunk has loaded loads it now and opens it
	// once mounted. After that, the widget listens for the event itself.
	useEffect(() => {
		if (Widget) return;
		const handleOpen = () => {
			setOpenRequested(true);
			loadWidget();
		};
		window.addEventListener(OPEN_MESSENGER_EVENT, handleOpen);
		return () => window.removeEventListener(OPEN_MESSENGER_EVENT, handleOpen);
	}, [Widget, loadWidget]);

	if (!Widget || (hidden && !openRequested)) return null;
	return <Widget openOnMount={openRequested} />;
}
