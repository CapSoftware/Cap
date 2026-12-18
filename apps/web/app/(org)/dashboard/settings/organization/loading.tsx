// Renders inside the settings layout, under its tab strip, so only the
// section and card rhythm is drawn here.
const fill = "bg-app-sunken motion-safe:animate-pulse";
const bar = `rounded ${fill}`;

export default function Loading() {
	return (
		<output aria-busy="true" className="flex flex-col gap-10">
			<span className="sr-only">Loading settings</span>
			{[0, 1].map((section) => (
				<div key={section} aria-hidden="true">
					<div className="flex items-center mb-3 min-h-8">
						<div className={`h-4 w-28 ${bar}`} />
					</div>
					<div className="rounded-xl border divide-y border-app-line divide-app-line bg-app-surface shadow-app-xs">
						{[0, 1, 2].map((row) => (
							<div
								key={row}
								className="flex flex-wrap gap-x-4 gap-y-3 justify-between items-center px-4 py-4 sm:px-5"
							>
								<div className="flex flex-col flex-1 gap-2 min-w-0 basis-64">
									<div className={`h-4 w-32 ${bar}`} />
									<div className={`h-3.5 w-full max-w-[16rem] ${bar}`} />
								</div>
								<div className={`h-8 w-full rounded-lg sm:w-60 ${fill}`} />
							</div>
						))}
					</div>
				</div>
			))}
		</output>
	);
}
