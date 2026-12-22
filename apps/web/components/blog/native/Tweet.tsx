import { type ReactNode, Suspense } from "react";
import { EmbeddedTweet, TweetContainer, TweetSkeleton } from "react-tweet";
import { getTweet } from "react-tweet/api";

type Post = {
	id: string;
	author: string;
	handle: string;
	date: string;
	children: ReactNode;
};

function SavedPost({ id, author, handle, date, children }: Post) {
	return (
		<TweetContainer>
			<div className="text-[length:var(--tweet-header-font-size)] leading-[var(--tweet-header-line-height)]">
				<span className="font-bold">{author}</span>{" "}
				<span className="text-[color:var(--tweet-font-color-secondary)]">
					@{handle}
				</span>
			</div>
			<div className="mt-3 space-y-5">{children}</div>
			<div className="mt-3 text-[length:var(--tweet-info-font-size)] leading-[var(--tweet-info-line-height)] text-[color:var(--tweet-font-color-secondary)]">
				<a
					href={`https://x.com/${handle}/status/${id}`}
					target="_blank"
					rel="noopener noreferrer"
					className="hover:underline"
				>
					{date} · View on X
				</a>
			</div>
		</TweetContainer>
	);
}

async function LoadedPost(post: Post) {
	const tweet = await getTweet(post.id).catch(() => undefined);
	return tweet ? <EmbeddedTweet tweet={tweet} /> : <SavedPost {...post} />;
}

/**
 * A real X embed, rendered on the server by react-tweet from X's public
 * syndication data, so it looks like X and needs no third-party script.
 * When X refuses that data, the post's own words are shown instead, with a
 * link to it. `x-embed` undoes the forced prose sizes in globals.css.
 */
export function Tweet(post: Post) {
	return (
		<div className="not-prose x-embed my-10 flex justify-center [&_.react-tweet-theme]:my-0">
			<Suspense fallback={<TweetSkeleton />}>
				<LoadedPost {...post} />
			</Suspense>
		</div>
	);
}
