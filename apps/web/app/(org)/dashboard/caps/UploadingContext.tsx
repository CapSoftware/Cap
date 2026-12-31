"use client";

import type { UploadStatus } from "@cap/recorder-core";
import { useStore } from "@tanstack/react-store";
import { Store } from "@tanstack/store";
import type React from "react";
import { createContext, useContext, useEffect, useState } from "react";

// Re-exported so existing importers keep working; the canonical definition
// lives in @cap/recorder-core alongside the uploader that produces it.
export type { UploadStatus } from "@cap/recorder-core";

interface UploadingContextType {
	organizationId?: string;
	uploadingStore: Store<{
		uploadStatus?: UploadStatus;
		organizationId?: string;
	}>;
	setUploadStatus: (state: UploadStatus | undefined) => void;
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
	const { uploadingStore, organizationId } = useUploadingContext();
	return useStore(
		uploadingStore,
		(s) =>
			[
				s.organizationId === organizationId && s.uploadStatus !== undefined,
				s.organizationId === organizationId &&
				s.uploadStatus &&
				"capId" in s.uploadStatus
					? s.uploadStatus.capId
					: null,
			] as const,
	);
}

export function UploadingProvider({
	children,
	organizationId,
}: {
	children?: React.ReactNode;
	organizationId?: string;
}) {
	const [uploadingStore] = useState<
		Store<{ uploadStatus?: UploadStatus; organizationId?: string }>
	>(() => new Store({}));

	return (
		<UploadingContext.Provider
			value={{
				organizationId,
				uploadingStore,
				setUploadStatus: (status: UploadStatus | undefined) => {
					uploadingStore.setState((state) => ({
						...state,
						organizationId,
						uploadStatus: status,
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

	useEffect(() => {
		const handleBeforeUnload = (e: BeforeUnloadEvent) => {
			if (uploadingStore.state.uploadStatus?.status) {
				e.preventDefault();
				// Chrome requires returnValue to be set
				e.returnValue = "";
				return "";
			}
		};

		window.addEventListener("beforeunload", handleBeforeUnload);
		return () => window.removeEventListener("beforeunload", handleBeforeUnload);
	}, [uploadingStore]);

	return null;
}
