import type { Video } from "@cap/web-domain";
import { Grid, useGrid } from "@virtual-grid/react";
import { type RefObject, useEffect, useRef, useState } from "react";
import type { VideoData } from "./AddVideosDialogBase";
import VideoCard from "./VideoCard";

interface VirtualizedVideoGridProps {
	videos: VideoData[];
	selectedVideos: string[];
	handleVideoToggle: (id: Video.VideoId) => void;
	entityVideoIds: Video.VideoId[];
	height?: number | string;
	rowHeight?: number;
}

const columnsForWidth = (width: number) =>
	width < 400 ? 1 : width < 560 ? 2 : 3;

const VirtualizedVideoGrid = ({
	videos,
	selectedVideos,
	handleVideoToggle,
	entityVideoIds,
	height = 400,
	rowHeight = 200,
}: VirtualizedVideoGridProps) => {
	const scrollRef = useRef<HTMLDivElement>(null);
	const [columns, setColumns] = useState(3);

	// Columns follow the dialog's own width, not the window's.
	useEffect(() => {
		const element = scrollRef.current;
		if (!element) return;
		const update = () => setColumns(columnsForWidth(element.offsetWidth));
		update();
		if (typeof ResizeObserver === "undefined") return;
		const observer = new ResizeObserver(update);
		observer.observe(element);
		return () => observer.disconnect();
	}, []);

	const grid = useGrid({
		scrollRef: scrollRef as RefObject<HTMLDivElement>, // React typing version mismatch
		count: videos.length,
		columns,
		gap: {
			y: 12,
			x: 12,
		},
		// Room for the selection badge that sits over each card's corner.
		padding: { top: 8, bottom: 8, left: 0, right: 8 },
		size: {
			height: rowHeight,
		},
		overscan: 5,
	});

	return (
		<div
			ref={scrollRef}
			style={{
				height,
				overflowX: "hidden",
			}}
			className="custom-scroll"
		>
			<Grid grid={grid}>
				{(index) => {
					const video = videos[index];
					if (!video) return null;

					return (
						<div key={video.id} className="w-full h-full">
							<VideoCard
								video={video}
								isSelected={selectedVideos.includes(video.id)}
								onToggle={() => handleVideoToggle(video.id)}
								isAlreadyInEntity={entityVideoIds?.includes(video.id) || false}
							/>
						</div>
					);
				}}
			</Grid>
		</div>
	);
};

export default VirtualizedVideoGrid;
