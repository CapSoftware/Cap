"use client";

import { SkeletonPage } from "@cap/ui";

// Same geometry as RecordVideoPage so nothing moves when it arrives.
export default function Loading() {
	return (
		<div className="flex flex-col flex-1 w-full">
			<SkeletonPage
				customSkeleton={(Skeleton) => (
					<div className="px-5 pt-12 pb-10 w-full sm:pt-20">
						<div className="mx-auto w-full max-w-[560px] min-w-0 flex flex-col items-center">
							<Skeleton
								baseColor="var(--app-sunken)"
								highlightColor="var(--app-hover)"
								className="!h-[20px] !w-[320px] max-w-full"
							/>
							<div className="flex flex-col gap-2 mt-5 w-full sm:flex-row sm:justify-center">
								<Skeleton
									baseColor="var(--app-sunken)"
									highlightColor="var(--app-hover)"
									containerClassName="block sm:inline-block"
									className="!h-[40px] sm:!h-[32px] !w-full sm:!w-[150px] !rounded-lg"
								/>
								<Skeleton
									baseColor="var(--app-sunken)"
									highlightColor="var(--app-hover)"
									containerClassName="hidden sm:inline-block"
									className="!h-[32px] !w-[160px] !rounded-lg"
								/>
							</div>
							<div className="mt-10 w-full rounded-xl border divide-y border-app-line divide-app-line bg-app-surface">
								{Array(7)
									.fill(0)
									.map((_, index) => (
										<div key={index.toString()} className="p-1">
											<div className="h-11" />
										</div>
									))}
							</div>
						</div>
					</div>
				)}
			/>
		</div>
	);
}
