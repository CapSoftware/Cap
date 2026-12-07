import { Uploader } from "./uploader";

export default function Home() {
	return (
		<main>
			<h1>Cap Infra starter</h1>
			<p>
				Pick a video. It uploads straight from your browser to Cap, plays as
				soon as it is ready and gets captions from its speech.
			</p>
			<Uploader />
		</main>
	);
}
