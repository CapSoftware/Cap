import { LogoSpinner } from "@cap/ui";
import type { Video } from "@cap/web-domain";
import clsx from "clsx";
import { Effect } from "effect";
import { ImageIcon, VideoIcon } from "lucide-react";
import Image from "next/image";
import type { CSSProperties, ReactNode } from "react";
import {
	createContext,
	memo,
	Suspense,
	use,
	useContext,
	useEffect,
	useRef,
	useState,
	useSyncExternalStore,
} from "react";
import { Icon } from "@/components/app-ui/icon";
import { durationParts } from "@/lib/date-format";
import { useEffectQuery } from "@/lib/EffectRuntime";
import { ThumbnailRequest } from "@/lib/Requests/ThumbnailRequest";

export type ImageLoadingStatus = "loading" | "success" | "error";

export type SeededThumbnails = {
	videoIds: readonly Video.VideoId[];
	urls: Promise<Record<string, string>>;
};

const SeededThumbnailsContext = createContext<SeededThumbnails | null>(null);

export function SeededThumbnailsProvider({
	value,
	children,
}: {
	value: SeededThumbnails | undefined;
	children: ReactNode;
}) {
	return (
		<SeededThumbnailsContext.Provider value={value ?? null}>
			{children}
		</SeededThumbnailsContext.Provider>
	);
}

type PreviewState = {
	videoId: Video.VideoId;
	hovered: boolean;
	status: ImageLoadingStatus;
};

interface VideoThumbnailProps {
	videoId: Video.VideoId;
	alt: string;
	imageClass?: string;
	objectFit?: CSSProperties["objectFit"];
	containerClass?: string;
	videoDuration?: number;
	imageStatus: ImageLoadingStatus;
	setImageStatus: (status: ImageLoadingStatus) => void;
	hasActiveUpload?: boolean;
	showPreview?: boolean;
	isScreenshot?: boolean;
	/** False when the caller draws its own upload status over the thumbnail. */
	showUploadSpinner?: boolean;
	/** Upload percentage (0 to 100), drawn as a thin bar on the bottom edge. */
	uploadProgress?: number;
}

export const formatDuration = (durationSecs: number) => {
	const duration = durationParts(Math.ceil(durationSecs));

	const totalHours = Math.floor(duration.asHours);
	const totalMinutes = Math.floor(duration.asMinutes);
	const remainingSeconds = duration.asSeconds % 60;

	if (totalHours > 0) {
		return `${totalHours} hr${totalHours > 1 ? "s" : ""}`;
	} else if (totalMinutes > 0) {
		return `${totalMinutes} min${totalMinutes > 1 ? "s" : ""}`;
	} else if (remainingSeconds > 0) {
		return `${remainingSeconds} sec${remainingSeconds !== 1 ? "s" : ""}`;
	} else {
		return "< 1 sec"; // For very short durations
	}
};

function getPreviewGifSrc(videoId: Video.VideoId) {
	return `/api/video/preview?videoId=${encodeURIComponent(videoId)}&fallback=none`;
}

// Signed thumbnail URLs last an hour. A seeded URL skips the refetch on mount,
// and is re-signed on later mounts once it is older than this, as before.
const SEEDED_THUMBNAIL_STALE_TIME = 5 * 60 * 1000;

export const useThumnailQuery = (
	videoId: Video.VideoId,
	enabled: boolean = true,
	seededUrl?: string,
) => {
	return useEffectQuery({
		queryKey: ThumbnailRequest.queryKey(videoId),
		queryFn: Effect.fn(function* () {
			return yield* Effect.request(
				new ThumbnailRequest.ThumbnailRequest({ videoId }),
				yield* ThumbnailRequest.DataLoaderResolver,
			);
		}),
		enabled,
		initialData: seededUrl,
		staleTime: seededUrl === undefined ? 0 : SEEDED_THUMBNAIL_STALE_TIME,
	});
};

const subscribeToNothing = () => () => {};

export const VideoThumbnail: React.FC<VideoThumbnailProps> = memo((props) => {
	const seeded = useContext(SeededThumbnailsContext);
	// The server HTML keeps the loading state and the image only mounts after
	// hydration, as it did with the client RPC. Rendering it in the HTML made the
	// thumbnails compete with the page's JS for bandwidth and delayed hydration.
	const hydrated = useSyncExternalStore(
		subscribeToNothing,
		() => true,
		() => false,
	);
	if (!seeded || !seeded.videoIds.includes(props.videoId)) {
		return <VideoThumbnailView {...props} />;
	}
	const pending = <VideoThumbnailView {...props} awaitingSeed />;
	if (!hydrated) return pending;
	return (
		<Suspense fallback={pending}>
			<SeededVideoThumbnail {...props} urls={seeded.urls} />
		</Suspense>
	);
});

function SeededVideoThumbnail({
	urls,
	...props
}: VideoThumbnailProps & { urls: SeededThumbnails["urls"] }) {
	const seededUrl = use(urls)[props.videoId];
	return <VideoThumbnailView {...props} seededUrl={seededUrl} />;
}

const VideoThumbnailView = memo(
	({
		videoId,
		alt,
		imageClass,
		objectFit = "cover",
		containerClass,
		videoDuration,
		imageStatus,
		setImageStatus,
		hasActiveUpload = false,
		showPreview = true,
		isScreenshot = false,
		showUploadSpinner = true,
		uploadProgress,
		awaitingSeed = false,
		seededUrl,
	}: VideoThumbnailProps & { awaitingSeed?: boolean; seededUrl?: string }) => {
		const thumbnailUrl = useThumnailQuery(
			videoId,
			!hasActiveUpload && !awaitingSeed,
			seededUrl,
		);
		const containerRef = useRef<HTMLDivElement>(null);
		const imageRef = useRef<HTMLImageElement>(null);
		const latestVideoId = useRef(videoId);
		const [previewState, setPreviewState] = useState<PreviewState>(() => ({
			videoId,
			hovered: false,
			status: "loading",
		}));
		latestVideoId.current = videoId;

		useEffect(() => {
			if (imageRef.current?.complete && imageRef.current.naturalWidth !== 0) {
				setImageStatus("success");
			}
		}, [setImageStatus]);

		useEffect(() => {
			const element = containerRef.current;
			if (!element) return;

			const setHovered = (hovered: boolean) => {
				const currentVideoId = latestVideoId.current;
				setPreviewState((state) => ({
					videoId: currentVideoId,
					hovered,
					status: state.videoId === currentVideoId ? state.status : "loading",
				}));
			};

			const handleMouseEnter = () => setHovered(true);
			const handleMouseLeave = () => setHovered(false);

			element.addEventListener("mouseenter", handleMouseEnter);
			element.addEventListener("mouseleave", handleMouseLeave);

			return () => {
				element.removeEventListener("mouseenter", handleMouseEnter);
				element.removeEventListener("mouseleave", handleMouseLeave);
			};
		}, []);

		const isEmpty = thumbnailUrl.isSuccess && !thumbnailUrl.data;
		const showPlaceholder =
			!hasActiveUpload &&
			(isEmpty || thumbnailUrl.isError || imageStatus === "error");
		const showLoading = hasActiveUpload
			? showUploadSpinner
			: !showPlaceholder &&
				(thumbnailUrl.isPending || imageStatus === "loading");
		const previewStatus =
			previewState.videoId === videoId ? previewState.status : "loading";
		const isPreviewHovered =
			previewState.videoId === videoId && previewState.hovered;
		const shouldShowPreview =
			showPreview &&
			isPreviewHovered &&
			!hasActiveUpload &&
			previewStatus !== "error";
		const setCurrentPreviewStatus = (status: ImageLoadingStatus) => {
			setPreviewState((state) => ({
				videoId,
				hovered: state.videoId === videoId ? state.hovered : false,
				status,
			}));
		};

		return (
			<div
				ref={containerRef}
				className={clsx(
					"overflow-hidden relative mx-auto w-full h-full bg-app-sunken rounded-t-xl aspect-video",
					containerClass,
				)}
			>
				<div className="flex absolute inset-0 z-10 justify-center items-center">
					{showPlaceholder ? (
						<Icon
							icon={isScreenshot ? ImageIcon : VideoIcon}
							size={20}
							className="text-fg-3"
						/>
					) : (
						showLoading &&
						!thumbnailUrl.data && (
							<LogoSpinner className="w-5 h-auto animate-spin motion-reduce:animate-none md:w-8" />
						)
					)}
				</div>
				{thumbnailUrl.data && (
					<Image
						ref={imageRef}
						src={thumbnailUrl.data}
						unoptimized
						fill={true}
						sizes="(max-width: 768px) 100vw, 33vw"
						alt={alt}
						key={videoId}
						style={{ objectFit }}
						className={clsx(
							"w-full h-full rounded-t-xl",
							imageClass,
							imageStatus === "loading" && "opacity-0",
						)}
						onLoad={() => setImageStatus("success")}
						onError={() => setImageStatus("error")}
					/>
				)}
				{shouldShowPreview && (
					<Image
						key={`${videoId}-preview`}
						src={getPreviewGifSrc(videoId)}
						alt=""
						aria-hidden="true"
						unoptimized
						fill={true}
						loading="lazy"
						sizes="(max-width: 768px) 100vw, 33vw"
						className={clsx(
							"object-cover absolute inset-0 z-20 w-full h-full rounded-t-xl transition-opacity duration-150",
							previewStatus === "success" ? "opacity-100" : "opacity-0",
						)}
						onLoad={() => setCurrentPreviewStatus("success")}
						onError={() => setCurrentPreviewStatus("error")}
					/>
				)}
				{uploadProgress !== undefined && (
					<div
						aria-hidden="true"
						className="absolute inset-x-0 bottom-0 z-30 h-0.5 bg-white/20"
					>
						<div
							className="h-full bg-white transition-[width] duration-200 ease-out motion-reduce:transition-none"
							style={{
								width: `${Math.min(100, Math.max(0, uploadProgress))}%`,
							}}
						/>
					</div>
				)}
				{videoDuration && (
					<p className="absolute bottom-2.5 left-2.5 z-10 px-1.5 py-[3px] text-[11px] font-medium tabular-nums leading-none text-white rounded-md backdrop-blur-sm bg-black/60">
						{formatDuration(videoDuration)}
					</p>
				)}
			</div>
		);
	},
);
