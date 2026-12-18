import { LogoSpinner } from "@cap/ui";
import type { Video } from "@cap/web-domain";
import clsx from "clsx";
import { Effect } from "effect";
import Image from "next/image";
import type { CSSProperties, ReactNode } from "react";
import {
	createContext,
	memo,
	Suspense,
	use,
	useContext,
	useEffect,
	useMemo,
	useRef,
	useState,
	useSyncExternalStore,
} from "react";
import { durationParts } from "@/lib/date-format";
import { useEffectQuery } from "@/lib/EffectRuntime";
import { ThumbnailRequest } from "@/lib/Requests/ThumbnailRequest";

export type ImageLoadingStatus = "loading" | "success" | "error";

export type SeededThumbnails = {
	videoIds: readonly Video.VideoId[];
	urls: Promise<Record<string, string>>;
};

type SeededThumbnailUrl = { url: string; signedAt: number };

const SeededThumbnailsContext = createContext<
	(SeededThumbnails & { signedAt: number }) | null
>(null);

export function SeededThumbnailsProvider({
	value,
	children,
}: {
	value: SeededThumbnails | undefined;
	children: ReactNode;
}) {
	// Seeded URLs are signed while the page renders, so the time the page's
	// seed arrives stands in for their signing time.
	const seeded = useMemo(
		() => (value ? { ...value, signedAt: Date.now() } : null),
		[value],
	);
	return (
		<SeededThumbnailsContext.Provider value={seeded}>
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

function generateRandomGrayScaleColor() {
	const minGrayScaleValue = 190;
	const maxGrayScaleValue = 235;
	const grayScaleValue = Math.floor(
		Math.random() * (maxGrayScaleValue - minGrayScaleValue) + minGrayScaleValue,
	);
	return `rgb(${grayScaleValue}, ${grayScaleValue}, ${grayScaleValue})`;
}

function getPreviewGifSrc(videoId: Video.VideoId) {
	return `/api/video/preview?videoId=${encodeURIComponent(videoId)}&fallback=none`;
}

// Signed thumbnail URLs expire an hour after signing. Mounted thumbnails are
// re-signed once their URL is older than the stale time, in the background too,
// and unused ones are dropped after the gc time, so a cached URL is at most 55
// minutes old.
const THUMBNAIL_STALE_TIME = 45 * 60 * 1000;
const THUMBNAIL_GC_TIME = 10 * 60 * 1000;
// Keeps a failing re-sign from retrying in a tight loop.
const THUMBNAIL_MIN_REFETCH_INTERVAL = 60 * 1000;

export const useThumnailQuery = (
	videoId: Video.VideoId,
	enabled: boolean = true,
	seeded?: SeededThumbnailUrl,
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
		initialData: () =>
			seeded && Date.now() - seeded.signedAt < THUMBNAIL_STALE_TIME
				? seeded.url
				: undefined,
		initialDataUpdatedAt: seeded?.signedAt,
		staleTime: THUMBNAIL_STALE_TIME,
		gcTime: THUMBNAIL_GC_TIME,
		refetchInterval: (query) =>
			query.state.dataUpdatedAt === 0
				? false
				: Math.max(
						query.state.dataUpdatedAt + THUMBNAIL_STALE_TIME - Date.now(),
						THUMBNAIL_MIN_REFETCH_INTERVAL,
					),
		refetchIntervalInBackground: true,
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
			<SeededVideoThumbnail
				{...props}
				urls={seeded.urls}
				signedAt={seeded.signedAt}
			/>
		</Suspense>
	);
});

function SeededVideoThumbnail({
	urls,
	signedAt,
	...props
}: VideoThumbnailProps & {
	urls: SeededThumbnails["urls"];
	signedAt: number;
}) {
	const url = use(urls)[props.videoId];
	return (
		<VideoThumbnailView
			{...props}
			seeded={url === undefined ? undefined : { url, signedAt }}
		/>
	);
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
		awaitingSeed = false,
		seeded,
	}: VideoThumbnailProps & {
		awaitingSeed?: boolean;
		seeded?: SeededThumbnailUrl;
	}) => {
		const thumbnailUrl = useThumnailQuery(
			videoId,
			!hasActiveUpload && !awaitingSeed,
			seeded,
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

		const randomGradient = `linear-gradient(to right, ${generateRandomGrayScaleColor()}, ${generateRandomGrayScaleColor()})`;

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

		const showError =
			!hasActiveUpload && (thumbnailUrl.isError || imageStatus === "error");
		const showLoading =
			hasActiveUpload || thumbnailUrl.isPending || imageStatus === "loading";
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
					`overflow-hidden relative mx-auto w-full h-full bg-black rounded-t-xl border-b border-gray-3 aspect-video`,
					containerClass,
				)}
			>
				<div className="flex absolute inset-0 z-10 justify-center items-center">
					{showError ? (
						<div
							className="w-full h-full"
							style={{ backgroundImage: randomGradient }}
						/>
					) : (
						showLoading &&
						!thumbnailUrl.data && (
							<LogoSpinner className="w-5 h-auto animate-spin md:w-8" />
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
						onError={() => {
							setImageStatus("error");
							// A URL that outlived its signature (after the computer slept,
							// for example) is re-signed. A fresh URL that fails is left
							// alone, so a broken image is not refetched in a loop.
							if (
								Date.now() - thumbnailUrl.dataUpdatedAt >
								THUMBNAIL_STALE_TIME
							) {
								void thumbnailUrl.refetch();
							}
						}}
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
				{videoDuration && (
					<p className="absolute bottom-2.5 left-2.5 z-10 px-1.5 py-[3px] text-[11px] font-medium tabular-nums leading-none text-white rounded-md backdrop-blur-sm bg-black/60">
						{formatDuration(videoDuration)}
					</p>
				)}
			</div>
		);
	},
);
