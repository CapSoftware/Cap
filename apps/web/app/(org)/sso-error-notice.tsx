export function SsoErrorNotice({
	error,
}: {
	error: string | null | undefined;
}) {
	if (error === "SignupBlocked") {
		return (
			<div
				role="alert"
				className="rounded-lg border border-app-line bg-app-accent-soft p-3 text-caption text-fg-1"
			>
				<p className="mb-1 text-ui font-medium">
					Interested in Cap? We're open source.
				</p>
				<p>
					If you're a competitor and interested in signing up to Cap, we're open
					source. I'm very flattered that you want to snoop around. Feel free to
					check out our codebase on{" "}
					<a
						className="rounded-sm font-medium text-app-accent-text underline underline-offset-2 focus-ring"
						href="https://github.com/CapSoftware/Cap"
						rel="noreferrer"
						target="_blank"
					>
						GitHub
					</a>
					, or{" "}
					<a
						className="rounded-sm font-medium text-app-accent-text underline underline-offset-2 focus-ring"
						href="mailto:richie@cap.so"
					>
						message Richie
					</a>
					, the founder, directly.
				</p>
			</div>
		);
	}

	if (error !== "SsoMissingProfileAttributes") return null;

	return (
		<div
			role="alert"
			className="rounded-lg border border-app-danger-line bg-app-danger-soft p-3 text-caption text-app-danger-text"
		>
			<p className="mb-1 text-ui font-medium">
				SSO profile details are missing
			</p>
			<p>
				Your identity provider didn't send your email, first name, and last
				name. Ask your IT administrator to check the SSO attribute mapping, then
				try again.
			</p>
		</div>
	);
}
