"use client";

import Image from "next/image";
import { useState } from "react";

const withAutoplay = (src: string) => {
	const url = new URL(src);
	url.searchParams.set("autoplay", "1");
	return url.toString();
};

export function CapEmbedPoster({
	src,
	poster,
	title,
}: {
	src: string;
	poster: string;
	title: string;
}) {
	const [playing, setPlaying] = useState(false);

	return (
		<div className="not-prose relative w-full overflow-hidden aspect-video rounded-[15px]">
			{playing ? (
				<iframe
					src={withAutoplay(src)}
					title={title}
					allow="autoplay; fullscreen; picture-in-picture"
					allowFullScreen
					className="absolute inset-0 size-full border-0"
				/>
			) : (
				<button
					type="button"
					onClick={() => setPlaying(true)}
					aria-label={`Play video: ${title}`}
					className="group absolute inset-0 size-full cursor-pointer"
				>
					<Image
						src={poster}
						alt=""
						fill
						priority
						sizes="(min-width: 1024px) 720px, 100vw"
						className="object-cover"
					/>
					<span className="flex absolute inset-0 justify-center items-center m-auto bg-blue-500 rounded-full transition-colors group-hover:bg-blue-600 size-12 xs:size-20">
						<svg
							aria-hidden="true"
							viewBox="0 0 24 24"
							className="ml-1 text-white fill-current size-5 xs:size-8"
						>
							<path d="M8 5.14v13.72a1 1 0 0 0 1.52.86l11.13-6.86a1 1 0 0 0 0-1.72L9.52 4.28A1 1 0 0 0 8 5.14z" />
						</svg>
					</span>
				</button>
			)}
		</div>
	);
}
