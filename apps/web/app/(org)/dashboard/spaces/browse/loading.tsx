const block = "rounded-md bg-app-sunken motion-safe:animate-pulse";

export default function Loading() {
	return (
		<output aria-label="Loading spaces" className="flex flex-col w-full h-full">
			<div className="flex flex-wrap gap-x-6 gap-y-4 justify-between items-center mb-4 w-full">
				<div className={`h-4 w-56 ${block}`} />
				<div className="flex gap-2 items-center w-full sm:w-auto">
					<div
						className={`flex-1 h-8 rounded-lg sm:flex-none sm:w-64 ${block}`}
					/>
					<div className={`h-8 w-28 rounded-lg ${block}`} />
				</div>
			</div>

			<div className="overflow-hidden rounded-xl border shadow-app-xs border-app-line bg-app-surface">
				<div className="flex items-center px-3 h-[37px] bg-app-bg sm:px-5">
					<div className={`h-3 w-16 ${block}`} />
				</div>
				{Array.from({ length: 7 }, (_, index) => (
					<div
						key={index.toString()}
						className="flex gap-3 items-center px-3 h-[52px] border-t border-app-line sm:px-5"
					>
						<div className={`size-7 rounded-full ${block}`} />
						<div className={`h-3.5 w-40 ${block}`} />
						<div className={`hidden ml-auto h-3 w-16 sm:block ${block}`} />
						<div className={`ml-auto h-6 w-16 rounded-full sm:ml-6 ${block}`} />
					</div>
				))}
			</div>
		</output>
	);
}
