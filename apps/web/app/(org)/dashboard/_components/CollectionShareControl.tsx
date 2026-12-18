"use client";

import { type Folder, PublicCollection } from "@cap/web-domain";
import { useMutation } from "@tanstack/react-query";
import clsx from "clsx";
import { Check, Copy, Globe, SlidersHorizontal } from "lucide-react";
import { useRouter } from "next/navigation";
import { useEffect, useState } from "react";
import { toast } from "sonner";
import { setCollectionLogo } from "@/actions/collections/logo";
import { setSpaceCollectionVisibility } from "@/actions/collections/visibility";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { Tooltip } from "@/components/Tooltip";
import { getClientErrorMessage } from "@/lib/client-error-message";
import { useEffectMutation, useRpcClient } from "@/lib/EffectRuntime";
import { useCopyCollectionLink } from "@/lib/public-collection-client";
import { useDashboardContext } from "../Contexts";
import { CollectionShareDialog } from "./CollectionShareDialog";

type PublicPageSettings = PublicCollection.PublicPageSettings;
type PublicPageSettingsUpdate = PublicCollection.PublicPageSettingsUpdate;

interface CollectionShareControlProps {
	kind: "folder" | "space";
	collectionId: string;
	isPublic: boolean;
	canManage: boolean;
	isPro: boolean;
	settings: PublicPageSettings | null;
}

export const CollectionShareControl = ({
	kind,
	collectionId,
	isPublic,
	canManage,
	isPro,
	settings,
}: CollectionShareControlProps) => {
	const router = useRouter();
	const rpc = useRpcClient();
	const { setUpgradeModalOpen } = useDashboardContext();
	const { url, copied, copy } = useCopyCollectionLink(collectionId);
	const displayUrl = url.replace(/^https?:\/\//, "");

	const [pub, setPub] = useState(isPublic);
	const [draft, setDraft] = useState(() =>
		PublicCollection.resolvePublicPageSettings(settings),
	);
	const [open, setOpen] = useState(false);
	const [savedAt, setSavedAt] = useState(0);

	useEffect(() => setPub(isPublic), [isPublic]);
	useEffect(
		() => setDraft(PublicCollection.resolvePublicPageSettings(settings)),
		[settings],
	);

	const onError = (error: unknown) => {
		setPub(isPublic);
		setDraft(PublicCollection.resolvePublicPageSettings(settings));
		toast.error(
			getClientErrorMessage(
				error,
				"Could not save the collection sharing settings.",
			),
		);
	};
	const onSuccess = () => {
		setSavedAt(Date.now());
		router.refresh();
	};

	const folderMutation = useEffectMutation({
		mutationFn: (data: {
			public?: boolean;
			settings?: PublicPageSettingsUpdate;
		}) =>
			rpc.FolderUpdate({
				id: collectionId as Folder.FolderId,
				public: data.public,
				publicPage: data.settings,
			}),
		onSuccess,
		onError,
	});

	const spaceMutation = useMutation({
		mutationFn: async (data: {
			public?: boolean;
			settings?: PublicPageSettingsUpdate;
		}) => {
			const result = await setSpaceCollectionVisibility({
				spaceId: collectionId,
				public: data.public,
				settings: data.settings,
			});
			if (!result.success) throw new Error(result.error);
		},
		onSuccess,
		onError,
	});

	const persist = (data: {
		public?: boolean;
		settings?: PublicPageSettingsUpdate;
	}) =>
		kind === "folder"
			? folderMutation.mutate(data)
			: spaceMutation.mutate(data);

	const logoMutation = useMutation({
		mutationFn: async (file: File | null) => {
			const formData = new FormData();
			formData.append("collectionId", collectionId);
			formData.append("kind", kind);
			if (file) formData.append("logo", file);
			else formData.append("remove", "true");

			const result = await setCollectionLogo(formData);
			if (!result.success) throw new Error(result.error);
		},
		onSuccess: (_data, file) => {
			router.refresh();
			toast.success(file ? "Logo updated" : "Logo removed");
		},
		onError: (error) =>
			toast.error(
				getClientErrorMessage(error, "Could not update the collection logo."),
			),
	});

	const isPending =
		folderMutation.isPending ||
		spaceMutation.isPending ||
		logoMutation.isPending;

	const handleTogglePublic = (next: boolean) => {
		if (next) {
			if (!isPro) {
				setOpen(false);
				setUpgradeModalOpen(true);
				return;
			}
			setPub(true);
			persist({ public: true });
			return;
		}
		setPub(false);
		persist({ public: false });
	};

	// Merge into the local draft optimistically, but persist only the patch.
	// The server merges it into the stored settings, so a concurrent logo
	// upload is never overwritten.
	const updateSettings = (patch: PublicPageSettingsUpdate) => {
		setDraft((prev) => ({ ...prev, ...patch }));
		persist({ settings: patch });
	};

	if (!pub && !canManage) return null;

	const dialog = canManage ? (
		<CollectionShareDialog
			open={open}
			onOpenChange={setOpen}
			kind={kind}
			collectionId={collectionId}
			isPublic={pub}
			isPro={isPro}
			isPending={isPending}
			savedAt={savedAt}
			settings={draft}
			onTogglePublic={handleTogglePublic}
			onUpdateSettings={updateSettings}
			onUploadLogo={(file) => logoMutation.mutate(file)}
			onRemoveLogo={() => logoMutation.mutate(null)}
			isUploadingLogo={logoMutation.isPending}
		/>
	) : null;

	// The space header's controls are 36px and folder headers' are 32px. Phones
	// get 40px squares, since the row scrolls sideways there.
	const height =
		kind === "space"
			? "sm:h-9 sm:[@media(pointer:coarse)]:h-10"
			: "sm:h-8 sm:[@media(pointer:coarse)]:h-10";
	const iconButton = clsx("px-0 w-10 h-10 sm:px-3 sm:w-auto", height);

	if (pub) {
		return (
			<div className="flex gap-2 items-center shrink-0">
				<Tooltip content={copied ? "Copied" : "Copy public link"}>
					<button
						type="button"
						onClick={copy}
						aria-label={copied ? "Public link copied" : "Copy public link"}
						className={clsx(
							"inline-flex gap-2 items-center px-3 h-10 rounded-lg border transition-colors duration-150 focus-ring border-app-line bg-app-surface text-ui text-fg-2 hover:bg-app-hover hover:text-fg-1",
							height,
						)}
					>
						<Icon icon={Globe} size={14} className="shrink-0 text-fg-3" />
						<span
							aria-hidden
							className="hidden truncate sm:inline max-w-[220px]"
						>
							{displayUrl}
						</span>
						<span aria-hidden className="sm:hidden">
							Copy link
						</span>
						<Icon
							icon={copied ? Check : Copy}
							size={14}
							className={
								copied ? "shrink-0 text-app-accent-text" : "shrink-0 text-fg-3"
							}
						/>
					</button>
				</Tooltip>
				{canManage && (
					<AppButton
						variant="secondary"
						className={iconButton}
						disabled={isPending}
						onClick={() => setOpen(true)}
					>
						<Icon icon={SlidersHorizontal} size={16} className="text-fg-3" />
						<span className="max-sm:sr-only">Customize</span>
					</AppButton>
				)}
				{dialog}
			</div>
		);
	}

	return (
		<>
			<AppButton
				variant="secondary"
				className={clsx("shrink-0", iconButton)}
				disabled={isPending}
				onClick={() => setOpen(true)}
			>
				<Icon icon={Globe} size={16} className="text-fg-3" />
				<span className="max-sm:sr-only">Share</span>
			</AppButton>
			{dialog}
		</>
	);
};
