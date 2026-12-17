import { MONO } from "../../_components/ui";

export function VideoDeleteDescription({
	video,
	unfinished,
}: {
	video: { id: string; name: string };
	unfinished: boolean;
}) {
	return (
		<span className="block [overflow-wrap:anywhere]">
			{unfinished ? "Remove" : "Delete"} “<bdi>{video.name}</bdi>”?
			<span className="my-2 block text-[13px] text-[#E8ECF4]">
				Video ID <code className={MONO}>{video.id}</code>
			</span>
			{unfinished
				? "Its file has not arrived. An upload still running somewhere else will fail."
				: "Its links stop playing within about a minute. Its files are removed and it stops counting toward storage."}
		</span>
	);
}
