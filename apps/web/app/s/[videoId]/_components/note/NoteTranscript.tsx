"use client";

import type { VideoNoteTranscriptTurn } from "@cap/database/schema";
import { Button } from "@cap/ui";
import type { Video } from "@cap/web-domain";
import { useQuery } from "@tanstack/react-query";
import { LoaderCircle, MessageSquare } from "lucide-react";
import { memo, useEffect, useMemo, useState } from "react";
import { getNoteTranscript } from "@/actions/videos/get-note-transcript";

const TURNS_PER_CHUNK = 200;
const TURN_BASE_HEIGHT = 38;
const TURN_LINE_HEIGHT = 22;
const TURN_CHARS_PER_LINE = 50;

const formatTurnTime = (startMs: number) => {
	const total = Math.max(0, Math.floor(startMs / 1000));
	const hours = Math.floor(total / 3600);
	const minutes = Math.floor((total % 3600) / 60);
	const seconds = total % 60;
	const pad = (value: number) => String(value).padStart(2, "0");
	return hours > 0
		? `${hours}:${pad(minutes)}:${pad(seconds)}`
		: `${pad(minutes)}:${pad(seconds)}`;
};

type TurnRow = VideoNoteTranscriptTurn & { id: string };
type TurnChunkData = { id: string; rows: TurnRow[]; height: number };

// Chunks off screen skip layout and paint until they are scrolled near, with
// a height estimated from their text so the scrollbar stays close to true.
const TurnChunk = memo(function TurnChunk({ chunk }: { chunk: TurnChunkData }) {
	return (
		<ol
			style={{
				contentVisibility: "auto",
				containIntrinsicHeight: `auto ${chunk.height}px`,
			}}
		>
			{chunk.rows.map((row) => (
				<li key={row.id} className="flex flex-col gap-0.5 pb-4">
					<p className="flex gap-2 items-baseline">
						<span className="text-[13px] font-medium truncate text-gray-12">
							{row.speaker}
						</span>
						<span className="font-mono text-[10px] tabular-nums text-gray-8 shrink-0">
							{formatTurnTime(row.startMs)}
						</span>
					</p>
					<p className="text-[13px] leading-[22px] text-gray-11 [overflow-wrap:anywhere]">
						{row.text}
					</p>
				</li>
			))}
		</ol>
	);
});

function TurnList({ turns }: { turns: VideoNoteTranscriptTurn[] }) {
	const chunks = useMemo(() => {
		const result: TurnChunkData[] = [];
		for (let start = 0; start < turns.length; start += TURNS_PER_CHUNK) {
			const rows = turns
				.slice(start, start + TURNS_PER_CHUNK)
				.map((turn, position) => ({
					...turn,
					id: `${turn.startMs}:${start + position}`,
				}));
			result.push({
				id: String(start),
				rows,
				height: rows.reduce(
					(height, row) =>
						height +
						TURN_BASE_HEIGHT +
						TURN_LINE_HEIGHT *
							Math.max(1, Math.ceil(row.text.length / TURN_CHARS_PER_LINE)),
					0,
				),
			});
		}
		return result;
	}, [turns]);
	const [shownChunks, setShownChunks] = useState(1);

	// Timers alone fire back to back between frames, which hands the browser
	// thousands of new rows at once. Waiting for a painted frame per chunk
	// keeps each frame's work small.
	useEffect(() => {
		if (shownChunks >= chunks.length) return;
		let timer: ReturnType<typeof setTimeout> | undefined;
		const frame = requestAnimationFrame(() => {
			timer = setTimeout(() => setShownChunks((count) => count + 1), 0);
		});
		return () => {
			cancelAnimationFrame(frame);
			clearTimeout(timer);
		};
	}, [shownChunks, chunks.length]);

	return (
		<div className="px-4 pt-4">
			{chunks.slice(0, shownChunks).map((chunk) => (
				<TurnChunk key={chunk.id} chunk={chunk} />
			))}
		</div>
	);
}

export function NoteTranscript({
	videoId,
	version,
}: {
	videoId: Video.VideoId;
	version: number;
}) {
	const { data, isPending, isFetching, refetch } = useQuery({
		queryKey: ["noteTranscript", videoId, version],
		queryFn: async () => {
			const result = await getNoteTranscript(videoId);
			if (!result.success) throw new Error("Transcript unavailable");
			return result.turns;
		},
		staleTime: Number.POSITIVE_INFINITY,
		gcTime: Number.POSITIVE_INFINITY,
		refetchOnWindowFocus: false,
		refetchOnReconnect: false,
		retry: false,
	});

	if (data) return <TurnList turns={data} />;

	if (isPending)
		return (
			<output
				aria-label="Loading transcript"
				className="flex h-full items-center justify-center"
			>
				<LoaderCircle className="size-5 animate-spin text-gray-9" />
			</output>
		);

	return (
		<div className="flex h-full items-center justify-center p-7">
			<div className="text-center">
				<div className="mx-auto mb-4 flex size-10 items-center justify-center rounded-full bg-gray-3 text-gray-9">
					<MessageSquare className="size-[18px]" />
				</div>
				<p className="mb-4 text-[13px] font-semibold text-gray-12">
					Transcript could not be loaded
				</p>
				<Button
					type="button"
					onClick={() => {
						void refetch();
					}}
					disabled={isFetching}
					variant="primary"
					size="sm"
					spinner={isFetching}
				>
					Try again
				</Button>
			</div>
		</div>
	);
}
