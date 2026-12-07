const block = "rounded-md bg-app-sunken motion-safe:animate-pulse";

export default function Loading() {
	return (
		<output aria-label="Loading space" className="flex flex-col w-full h-full">
			<div className="flex gap-2 items-center mb-6">
				<div className={`h-8 w-28 rounded-lg ${block}`} />
				<div className={`h-8 w-24 rounded-lg ${block}`} />
				<div className="flex gap-2 items-center ml-auto">
					<div className={`h-8 w-28 rounded-lg ${block}`} />
					<div className={`size-8 rounded-lg ${block}`} />
				</div>
			</div>

			<div className={`mb-3 h-4 w-16 ${block}`} />
			<div className="grid grid-cols-1 gap-3 mb-8 sm:grid-cols-2">
				<div className={`h-[50px] rounded-xl ${block}`} />
				<div className={`h-[50px] rounded-xl ${block}`} />
			</div>

			<div className={`mb-4 h-4 w-40 ${block}`} />
			<div className="grid grid-cols-1 gap-x-5 gap-y-6 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4 2xl:grid-cols-5">
				{Array.from({ length: 10 }, (_, index) => (
					<div key={index.toString()} className="flex flex-col">
						<div className={`w-full aspect-video rounded-xl ${block}`} />
						<div className="flex flex-col gap-2 px-0.5 pt-3">
							<div className={`h-3.5 w-3/4 ${block}`} />
							<div className={`h-3 w-1/3 ${block}`} />
						</div>
					</div>
				))}
			</div>
		</output>
	);
}
