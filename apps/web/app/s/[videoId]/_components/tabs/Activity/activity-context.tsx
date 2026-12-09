"use client";

import { createContext, useContext } from "react";

export interface ActivityContextValue {
	/** The viewer owns this cap, so the composer never addresses them. */
	isOwner: boolean;
	/** Screenshots have no timeline, so comments carry no jump-to time. */
	isScreenshot: boolean;
}

const DEFAULT_VALUE: ActivityContextValue = {
	isOwner: false,
	isScreenshot: false,
};

export const ActivityContext =
	createContext<ActivityContextValue>(DEFAULT_VALUE);

export const useActivityContext = () => useContext(ActivityContext);

export const firstName = (name: string | null | undefined) =>
	name?.trim().split(/\s+/)[0] || null;
