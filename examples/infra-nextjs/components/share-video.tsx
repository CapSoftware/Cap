type Props = { shareUrl: string; embedUrl: string };

export function ShareVideo({ shareUrl, embedUrl }: Props) {
	const embedCode = `<iframe src="${embedUrl}" style="width: 100%; aspect-ratio: 16 / 9; border: 0" allow="autoplay; fullscreen" allowfullscreen loading="lazy"></iframe>`;

	return (
		<section className="share">
			<h2>Share</h2>
			<label>
				Link to Cap's hosted player
				<input readOnly value={shareUrl} />
			</label>
			<label>
				Embed code for any page
				<textarea readOnly rows={3} value={embedCode} />
			</label>
		</section>
	);
}
