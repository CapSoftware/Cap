import { Button, Popover, PopoverContent, PopoverTrigger } from "@cap/ui";
import clsx from "clsx";
import { ArrowUp, HardDrive, Info, Link2 } from "lucide-react";
import { motion } from "motion/react";
import { memo, useEffect, useRef, useState } from "react";
import { useDashboardContext } from "@/app/(org)/dashboard/Contexts";
import { Icon } from "@/components/app-ui/icon";
import { Tooltip } from "@/components/Tooltip";

const focusOutline =
	"outline-none focus-visible:outline focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-[color:var(--app-accent)]";

export const UsageButton = memo(
	({
		subscribed,
		toggleMobileNav,
	}: {
		subscribed: boolean;
		toggleMobileNav?: () => void;
	}) => {
		const { sidebarCollapsed, shareableLinkUsage, setUpgradeModalOpen } =
			useDashboardContext();

		// Pro status lives in billing, so the sidebar footer stays quiet for
		// subscribers.
		if (subscribed) return null;

		const openUpgrade = () => {
			setUpgradeModalOpen(true);
			toggleMobileNav?.();
		};

		if (sidebarCollapsed) {
			return (
				<Tooltip
					position="right"
					content={
						shareableLinkUsage
							? `Upgrade to Pro. ${shareableLinkUsage.used}/${shareableLinkUsage.limit} shareable links used this month.`
							: "Upgrade to Pro"
					}
				>
					<Button
						variant="blue"
						onClick={openUpgrade}
						aria-label="Upgrade to Pro"
						className="p-0 mx-auto w-10 h-10 rounded-full min-w-[unset] max-w-10"
					>
						<Icon icon={ArrowUp} size={16} className="text-white" />
					</Button>
				</Tooltip>
			);
		}

		if (!shareableLinkUsage) {
			return (
				<Button
					variant="blue"
					size="sm"
					onClick={openUpgrade}
					className="w-full h-9"
				>
					Upgrade to Pro
				</Button>
			);
		}

		return (
			<div className="p-3 w-full rounded-xl border border-app-line bg-app-surface">
				<ShareableLinksMeter
					used={shareableLinkUsage.used}
					limit={shareableLinkUsage.limit}
					onShowBenefits={openUpgrade}
				/>
				<Button
					variant="blue"
					size="sm"
					onClick={openUpgrade}
					className="mt-3 w-full h-9"
				>
					Upgrade to Pro
				</Button>
				<button
					type="button"
					onClick={openUpgrade}
					className={clsx(
						"mt-1 w-full min-h-8 rounded-md text-micro text-center text-fg-3 transition-colors duration-150 hover:text-fg-1",
						focusOutline,
					)}
				>
					What&apos;s included in Pro?
				</button>
			</div>
		);
	},
);

const ShareableLinksMeter = ({
	used,
	limit,
	onShowBenefits,
}: {
	used: number;
	limit: number;
	onShowBenefits?: () => void;
}) => {
	const atLimit = used >= limit;
	const [infoOpen, setInfoOpen] = useState(false);
	const closeTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

	const openInfo = () => {
		if (closeTimer.current) clearTimeout(closeTimer.current);
		setInfoOpen(true);
	};
	// Grace delay so the pointer can cross the gap between the trigger and
	// the panel without the panel closing underneath it.
	const scheduleInfoClose = () => {
		if (closeTimer.current) clearTimeout(closeTimer.current);
		closeTimer.current = setTimeout(() => setInfoOpen(false), 150);
	};
	useEffect(
		() => () => {
			if (closeTimer.current) clearTimeout(closeTimer.current);
		},
		[],
	);

	return (
		<div>
			<div className="flex justify-between items-center">
				<div className="flex gap-1.5 items-center">
					<span className="text-caption font-medium text-fg-2">
						Shareable links
					</span>
					<Popover open={infoOpen} onOpenChange={setInfoOpen}>
						<PopoverTrigger asChild>
							<button
								type="button"
								aria-label="About video limits"
								onMouseEnter={openInfo}
								onMouseLeave={scheduleInfoClose}
								onFocus={openInfo}
								onBlur={scheduleInfoClose}
								// preventDefault stops Radix's toggle-on-click, so a tap
								// (which fires mouseenter then click) opens instead of
								// opening and immediately closing again.
								onClick={(event) => {
									event.preventDefault();
									openInfo();
								}}
								className={clsx(
									"hit flex items-center rounded-sm text-fg-3 transition-colors duration-150 hover:text-fg-2 data-[state=open]:text-fg-2",
									focusOutline,
								)}
							>
								<Icon icon={Info} size={14} />
							</button>
						</PopoverTrigger>
						<PopoverContent
							side="top"
							align="start"
							sideOffset={8}
							onOpenAutoFocus={(event) => event.preventDefault()}
							onMouseEnter={openInfo}
							onMouseLeave={scheduleInfoClose}
							className="z-[60] p-0 w-72 border shadow-lg bg-gray-1 border-gray-4"
						>
							<div className="px-4 py-3 border-b border-gray-4">
								<p className="text-[13px] font-medium text-gray-12">
									Video limits
								</p>
								<p className="mt-0.5 text-xs text-gray-10">
									What counts toward your free plan
								</p>
							</div>
							<div className="flex flex-col gap-3.5 px-4 py-3.5">
								<div className="flex gap-3 items-start">
									<div className="flex justify-center items-center mt-0.5 rounded-md bg-gray-3 shrink-0 size-7">
										<Icon icon={Link2} size={14} className="text-fg-2" />
									</div>
									<div>
										<p className="text-xs font-medium text-gray-12">
											Shareable links
										</p>
										<p className="mt-0.5 text-xs leading-relaxed text-gray-10">
											{limit} per month on the free plan. Resets on the 1st of
											each month.
										</p>
									</div>
								</div>
								<div className="flex gap-3 items-start">
									<div className="flex justify-center items-center mt-0.5 rounded-md bg-gray-3 shrink-0 size-7">
										<Icon icon={HardDrive} size={14} className="text-fg-2" />
									</div>
									<div>
										<p className="text-xs font-medium text-gray-12">
											Unlimited Studio mode videos
										</p>
										<p className="mt-0.5 text-xs leading-relaxed text-gray-10">
											Saved to your device. Always free.
										</p>
									</div>
								</div>
							</div>
							{onShowBenefits && (
								<button
									type="button"
									onClick={() => {
										setInfoOpen(false);
										onShowBenefits();
									}}
									className="flex justify-between items-center px-4 py-2.5 w-full text-xs font-medium border-t transition-colors border-gray-4 text-gray-11 hover:text-gray-12 hover:bg-gray-2"
								>
									What are the benefits of Pro?
									<span aria-hidden className="text-gray-9">
										&rarr;
									</span>
								</button>
							)}
						</PopoverContent>
					</Popover>
				</div>
				<span
					className={clsx(
						"text-xs font-semibold tabular-nums",
						atLimit ? "text-red-500" : "text-gray-12",
					)}
				>
					{used}/{limit}
				</span>
			</div>
			<div className="overflow-hidden mt-2.5 w-full h-1.5 rounded-full bg-gray-4">
				<motion.div
					initial={{ width: 0 }}
					animate={{
						width: `${Math.min(100, Math.round((used / limit) * 100))}%`,
					}}
					transition={{
						type: "spring",
						stiffness: 110,
						damping: 20,
						delay: 0.15,
					}}
					className={clsx(
						"h-full rounded-full",
						atLimit ? "bg-red-500" : "bg-blue-500",
					)}
				/>
			</div>
			{atLimit && (
				<p className="mt-2 text-[11px] leading-snug text-gray-10">
					Links over the limit stay locked unless you upgrade. You get {limit}{" "}
					new links on the 1st.
				</p>
			)}
		</div>
	);
};
