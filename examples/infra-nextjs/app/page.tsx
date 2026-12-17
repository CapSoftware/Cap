import Link from "next/link";
import { connection } from "next/server";
import { Uploader } from "@/components/uploader";
import { type CapVideo, capApi } from "@/lib/cap";
import { currentUserId } from "@/lib/user";

export default async function Home() {
	await connection();
	if (!process.env.CAP_SECRET_KEY) {
		return (
			<>
				<h1>Almost there</h1>
				<p>
					Set <code>CAP_SECRET_KEY</code> to your Cap Infra secret key, then
					restart the server.
				</p>
			</>
		);
	}

	const userId = await currentUserId();
	const videos = userId
		? await capApi<CapVideo[]>(
				"GET",
				`/videos?limit=20&userId=${encodeURIComponent(userId)}`,
			)
		: [];

	return (
		<>
			<h1>Your videos</h1>
			<Uploader />
			{videos.length > 0 && (
				<ul className="videos">
					{videos.map((video) => (
						<li key={video.id}>
							<Link href={`/videos/${encodeURIComponent(video.id)}`}>
								{video.posterUrl ? (
									<img src={video.posterUrl} alt="" loading="lazy" />
								) : (
									<span className="poster" />
								)}
								<span>{video.name}</span>
								<span className="muted">{video.status}</span>
							</Link>
						</li>
					))}
				</ul>
			)}
		</>
	);
}
