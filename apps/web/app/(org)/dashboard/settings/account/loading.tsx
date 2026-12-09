const sections = [
	{ title: "Profile", height: 364 },
	{ title: "Passkeys", height: 72 },
	{ title: "Cap CLI access", height: 72 },
	{ title: "Sessions", height: 72 },
];

export default function Loading() {
	return (
		<div
			className="flex flex-col gap-10 mx-auto w-full max-w-4xl"
			aria-busy="true"
		>
			<output className="sr-only">Loading settings</output>
			{sections.map((section) => (
				<section key={section.title} aria-hidden="true">
					<div className="flex items-center mb-3 min-h-8">
						<h2 className="font-medium text-title-sm text-fg-1">
							{section.title}
						</h2>
					</div>
					<div
						className="rounded-xl border shadow-app-xs border-app-line bg-app-surface"
						style={{ height: section.height }}
					/>
				</section>
			))}
		</div>
	);
}
