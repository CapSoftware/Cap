import { SkeletonPage } from "@cap/ui";
import clsx from "clsx";

const BASE = "var(--app-sunken)";
const HIGHLIGHT = "var(--app-hover)";

// Mirrors NotificationItem's box (px-4 py-3, 32px avatar, 13px headline,
// 12px meta) so nothing shifts when the rows arrive.
export const NotificationItemSkeleton = ({
	className,
}: {
	className?: string;
}) => {
	return (
		<SkeletonPage
			customSkeleton={(Skeleton) => (
				<div className={clsx("flex gap-3 px-4 py-3", className)}>
					<Skeleton
						baseColor={BASE}
						highlightColor={HIGHLIGHT}
						containerClassName="flex shrink-0"
						className="!size-8 !rounded-full"
					/>
					<div className="flex flex-col flex-1 gap-1.5 justify-center min-w-0">
						<Skeleton
							baseColor={BASE}
							highlightColor={HIGHLIGHT}
							className="!h-3.5 !w-40 max-w-full"
						/>
						<Skeleton
							baseColor={BASE}
							highlightColor={HIGHLIGHT}
							className="!h-3 !w-16"
						/>
					</div>
				</div>
			)}
		/>
	);
};

export const NotificationsSkeleton = ({ count = 4 }: { count?: number }) => {
	return (
		<div aria-hidden>
			{Array.from({ length: count }).map((_, i) => (
				<NotificationItemSkeleton key={i.toString()} />
			))}
		</div>
	);
};

export default NotificationsSkeleton;
