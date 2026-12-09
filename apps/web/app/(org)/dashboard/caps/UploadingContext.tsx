"use client";

import type { UploadStatus } from "@cap/recorder-core";
import { useStore } from "@tanstack/react-store";
import { Store } from "@tanstack/store";
import type React from "react";
import { createContext, useContext, useEffect, useState } from "react";

// Re-exported so existing importers keep working; the canonical definition
// lives in @cap/recorder-core alongside the uploader that produces it.
export type { UploadStatus } from "@cap/recorder-core";

type UploadingState = { uploadStatus?: UploadStatus; fileName?: string };

interface UploadingContextType {
	uploadingStore: Store<UploadingState>;
	setUploadStatus: (
		status: UploadStatus | undefined,
		meta?: { fileName?: string },
	) => void;
}

const UploadingContext = createContext<UploadingContextType | undefined>(
	undefined,
);

export function useUploadingContext() {
	const context = useContext(UploadingContext);
	if (!context)
		throw new Error(
			"useUploadingContext must be used within an UploadingProvider",
		);
	return context;
}

export function useUploadingStatus() {
	const { uploadingStore } = useUploadingContext();
	return useStore(
		uploadingStore,
		(s) =>
			[
				s.uploadStatus !== undefined,
				s.uploadStatus && "capId" in s.uploadStatus
					? s.uploadStatus.capId
					: null,
			] as const,
	);
}

export function UploadingProvider({ children }: { children: React.ReactNode }) {
	const [uploadingStore] = useState<Store<UploadingState>>(() => new Store({}));

	return (
		<UploadingContext.Provider
			value={{
				uploadingStore,
				setUploadStatus: (status, meta) => {
					uploadingStore.setState((state) => ({
						...state,
						uploadStatus: status,
						fileName: status ? (meta?.fileName ?? state.fileName) : undefined,
					}));
				},
			}}
		>
			{children}

			<ForbidLeaveWhenUploading />
		</UploadingContext.Provider>
	);
}

// Separated to prevent rerendering whole tree
function ForbidLeaveWhenUploading() {
	const { uploadingStore } = useUploadingContext();
	const uploadStatus = useStore(uploadingStore, (state) => state.uploadStatus);

	useEffect(() => {
		const handleBeforeUnload = (e: BeforeUnloadEvent) => {
			if (uploadStatus?.status) {
				e.preventDefault();
				// Chrome requires returnValue to be set
				e.returnValue = "";
				return "";
			}
		};

		window.addEventListener("beforeunload", handleBeforeUnload);
		return () => window.removeEventListener("beforeunload", handleBeforeUnload);
	}, [uploadStatus]);

	return null;
}
