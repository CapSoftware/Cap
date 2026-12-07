"use client";

import { faAndroid } from "@fortawesome/free-brands-svg-icons/faAndroid";
import { faApple } from "@fortawesome/free-brands-svg-icons/faApple";
import { faEdge } from "@fortawesome/free-brands-svg-icons/faEdge";
import { faLinux } from "@fortawesome/free-brands-svg-icons/faLinux";
import { faUbuntu } from "@fortawesome/free-brands-svg-icons/faUbuntu";
import { faWindows } from "@fortawesome/free-brands-svg-icons/faWindows";
import clsx from "clsx";
import getUnicodeFlagIcon from "country-flag-icons/unicode";
import { motion, useReducedMotion } from "framer-motion";
import {
	ChevronRight,
	Globe2,
	Monitor,
	Play,
	Smartphone,
	Tablet,
} from "lucide-react";
import Image from "next/image";
import { useRouter, useSearchParams } from "next/navigation";
import {
	type KeyboardEvent,
	type ReactNode,
	useId,
	useRef,
	useState,
} from "react";
import { Icon } from "@/components/app-ui/icon";
import { FontAwesomeIcon } from "@/components/FontAwesomeIcon";
import type { BreakdownRow } from "../types";
import { GlobeDoodle, LaptopDoodle, StackDoodle } from "./Doodles";
import { countryName, formatCompact, formatPercent } from "./format";

export interface OtherStatsData {
	countries: BreakdownRow[];
	cities: BreakdownRow[];
	browsers: BreakdownRow[];
	operatingSystems: BreakdownRow[];
	deviceTypes: BreakdownRow[];
	topCaps?: Array<BreakdownRow & { id?: string }> | null;
}

interface OtherStatsProps {
	data: OtherStatsData;
	isLoading?: boolean;
}

type Row = {
	key: string;
	label: string;
	icon: ReactNode;
	views: number;
	percentage: number;
	onSelect?: () => void;
};

type Tab = {
	id: string;
	label: string;
	rows: Row[];
};

const isRegionCode = (code: string | null | undefined): code is string =>
	!!code && /^[A-Za-z]{2}$/.test(code.trim());

// Unassigned codes such as "XX" come back from Intl unchanged, so a name that
// differs from the code is the sign of a real region.
const knownRegion = (code: string | null | undefined) => {
	if (!isRegionCode(code)) return null;
	const name = countryName(code);
	return name.toUpperCase() !== code.trim().toUpperCase() ? name : null;
};

const regionLabel = (code: string) =>
	isRegionCode(code) ? (knownRegion(code) ?? "Unknown") : countryName(code);

const flag = (code: string | null | undefined) => {
	if (!isRegionCode(code) || !knownRegion(code)) {
		return <Icon icon={Globe2} className="text-fg-2" />;
	}
	return (
		<span className="text-[15px] leading-none" aria-hidden="true">
			{getUnicodeFlagIcon(code.trim().toUpperCase())}
		</span>
	);
};

const BROWSER_LOGOS: Record<string, string> = {
	chrome: "google-chrome",
	firefox: "firefox",
	safari: "safari",
	opera: "opera",
	brave: "brave",
	vivaldi: "vivaldi",
	yandex: "yandex",
	duckduckgo: "duckduckgo",
	"internet explorer": "explorer",
};

const browserIcon = (name: string) => {
	const lower = name.toLowerCase();
	if (lower.includes("edge")) {
		return <FontAwesomeIcon icon={faEdge} className="size-4 text-[#0f7cd8]" />;
	}
	const logo = BROWSER_LOGOS[lower];
	if (!logo) return <Icon icon={Globe2} className="text-fg-2" />;
	return (
		<Image
			src={`/logos/browsers/${logo}.svg`}
			alt=""
			width={16}
			height={16}
			className="size-4"
		/>
	);
};

const osIcon = (name: string) => {
	const lower = name.toLowerCase();
	if (lower.includes("mac") || lower === "ios")
		return <FontAwesomeIcon icon={faApple} className="size-4 text-fg-1" />;
	if (lower.includes("windows"))
		return (
			<FontAwesomeIcon icon={faWindows} className="size-4 text-[#0078d4]" />
		);
	if (lower.includes("android"))
		return (
			<FontAwesomeIcon icon={faAndroid} className="size-4 text-[#3ddc84]" />
		);
	if (lower.includes("ubuntu"))
		return (
			<FontAwesomeIcon icon={faUbuntu} className="size-4 text-[#e95420]" />
		);
	if (lower.includes("linux") || lower.includes("fedora"))
		return <FontAwesomeIcon icon={faLinux} className="size-4 text-fg-1" />;
	return <Icon icon={Monitor} className="text-fg-2" />;
};

const deviceIcon = (name: string) => {
	const lower = name.toLowerCase();
	if (lower === "mobile")
		return <Icon icon={Smartphone} className="text-fg-2" />;
	if (lower === "tablet") return <Icon icon={Tablet} className="text-fg-2" />;
	return <Icon icon={Monitor} className="text-fg-2" />;
};

const toRows = (
	rows: BreakdownRow[],
	map: (row: BreakdownRow) => Pick<Row, "label" | "icon">,
): Row[] =>
	rows
		.filter((row) => row.name?.trim())
		.map((row, i) => ({
			key: `${row.name}-${row.subtitle ?? ""}-${i}`,
			views: row.views,
			percentage: row.percentage,
			...map(row),
		}));

export default function OtherStats({ data, isLoading }: OtherStatsProps) {
	const router = useRouter();
	const range = useSearchParams().get("range");

	const locationTabs: Tab[] = [
		{
			id: "country",
			label: "Country",
			rows: toRows(data.countries, (row) => ({
				label: regionLabel(row.name),
				icon: flag(row.name),
			})),
		},
		{
			id: "city",
			label: "City",
			rows: toRows(data.cities, (row) => ({
				label: row.subtitle?.trim()
					? `${row.name}, ${countryName(row.subtitle)}`
					: row.name,
				icon: flag(row.subtitle),
			})),
		},
	];

	const techTabs: Tab[] = [
		{
			id: "browser",
			label: "Browser",
			rows: toRows(data.browsers, (row) => ({
				label: row.name,
				icon: browserIcon(row.name),
			})),
		},
		{
			id: "os",
			label: "OS",
			rows: toRows(data.operatingSystems, (row) => ({
				label: row.name,
				icon: osIcon(row.name),
			})),
		},
		{
			id: "device",
			label: "Device",
			rows: toRows(data.deviceTypes, (row) => ({
				label: row.name,
				icon: deviceIcon(row.name),
			})),
		},
	];

	const topCaps = data.topCaps;

	return (
		<div className="grid grid-cols-1 gap-5 w-full lg:grid-cols-2">
			<BreakdownCard
				label="Location"
				tabs={locationTabs}
				isLoading={isLoading}
				empty={{
					doodle: <GlobeDoodle />,
					title: "Nowhere yet",
					body: "Countries and cities show up as people watch.",
				}}
			/>
			<BreakdownCard
				label="Technology"
				tabs={techTabs}
				isLoading={isLoading}
				empty={{
					doodle: <LaptopDoodle />,
					title: "No devices yet",
					body: "Browsers, systems and devices show up as people watch.",
				}}
			/>
			{topCaps && (
				<BreakdownCard
					label="Top Caps"
					className="lg:col-span-2"
					tabs={[
						{
							id: "caps",
							label: "Top Caps",
							rows: topCaps.map(({ id, ...row }, i) => ({
								key: id || `${row.name}-${i}`,
								label: row.name,
								icon: (
									<span className="flex justify-center items-center rounded-md size-5 bg-app-sunken">
										<Play
											aria-hidden
											className="size-2.5 fill-fg-2 text-fg-2"
										/>
									</span>
								),
								views: row.views,
								percentage: row.percentage,
								onSelect: id
									? () => {
											const params = new URLSearchParams({ capId: id });
											if (range) params.set("range", range);
											router.push(`/dashboard/analytics?${params.toString()}`);
										}
									: undefined,
							})),
						},
					]}
					isLoading={isLoading}
					empty={{
						doodle: <StackDoodle />,
						title: "No Caps watched yet",
						body: "Your most watched Caps will line up here.",
					}}
				/>
			)}
		</div>
	);
}

function BreakdownCard({
	label,
	tabs,
	isLoading,
	empty,
	className,
}: {
	label: string;
	tabs: Tab[];
	isLoading?: boolean;
	empty: { doodle: ReactNode; title: string; body: string };
	className?: string;
}) {
	const [activeId, setActiveId] = useState(tabs[0]?.id ?? "");
	const baseId = useId();
	const tabRefs = useRef<Array<HTMLButtonElement | null>>([]);
	const active = tabs.find((t) => t.id === activeId) ?? tabs[0];
	const activeIndex = Math.max(0, tabs.indexOf(active as Tab));
	const rows = active?.rows ?? [];
	const max = rows.reduce((m, r) => Math.max(m, r.views), 0);
	const hasTabs = tabs.length > 1;
	const tabId = (id: string) => `${baseId}-tab-${id}`;
	const panelId = `${baseId}-panel`;

	const onTabKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
		const last = tabs.length - 1;
		const next =
			event.key === "ArrowRight"
				? activeIndex === last
					? 0
					: activeIndex + 1
				: event.key === "ArrowLeft"
					? activeIndex === 0
						? last
						: activeIndex - 1
					: event.key === "Home"
						? 0
						: event.key === "End"
							? last
							: null;
		if (next === null) return;
		event.preventDefault();
		const tab = tabs[next];
		if (!tab) return;
		setActiveId(tab.id);
		tabRefs.current[next]?.focus();
	};

	return (
		<section
			aria-label={hasTabs ? label : undefined}
			className={clsx(
				"flex flex-col w-full rounded-xl border shadow-app-xs bg-app-surface border-app-line",
				hasTabs && "min-h-[460px]",
				className,
			)}
		>
			<div className="flex justify-between items-center px-3 pt-3 pb-2">
				{hasTabs ? (
					<div
						className="inline-flex gap-0.5 items-center p-0.5 rounded-full bg-app-sunken"
						role="tablist"
						aria-label={label}
					>
						{tabs.map((tab, index) => {
							const selected = tab.id === active?.id;
							return (
								<button
									key={tab.id}
									ref={(node) => {
										tabRefs.current[index] = node;
									}}
									id={tabId(tab.id)}
									type="button"
									role="tab"
									aria-selected={selected}
									aria-controls={panelId}
									tabIndex={selected ? 0 : -1}
									onClick={() => setActiveId(tab.id)}
									onKeyDown={onTabKeyDown}
									className={clsx(
										"relative h-8 max-sm:h-10 px-3 text-ui font-medium rounded-full transition-colors duration-150 ease-snap focus-ring",
										selected ? "text-fg-1" : "text-fg-2 hover:text-fg-1",
									)}
								>
									{selected && (
										<motion.span
											layoutId={`${baseId}-pill`}
											className="absolute inset-0 rounded-full bg-app-surface shadow-app-sm dark:bg-gray-5"
											transition={{
												type: "spring",
												stiffness: 500,
												damping: 38,
											}}
										/>
									)}
									<span className="relative">{tab.label}</span>
								</button>
							);
						})}
					</div>
				) : (
					<h2 className="px-2 py-1.5 font-medium text-title-sm text-fg-1">
						{tabs[0]?.label}
					</h2>
				)}
				<span className="pr-2 font-medium text-ui text-fg-2">Views</span>
			</div>

			{/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: the label is only set when the role is tabpanel. */}
			<div
				id={hasTabs ? panelId : undefined}
				role={hasTabs ? "tabpanel" : undefined}
				aria-labelledby={hasTabs && active ? tabId(active.id) : undefined}
				className="flex flex-col flex-1 px-2 pb-3"
			>
				{isLoading ? (
					<div className="flex flex-col gap-1 pt-1">
						{[86, 64, 48, 36, 28, 20].map((w) => (
							<div key={w} className="relative h-10 rounded-lg">
								<div
									className="absolute inset-y-0 left-0 rounded-lg animate-pulse motion-reduce:animate-none bg-app-sunken"
									style={{ width: `${w}%` }}
								/>
							</div>
						))}
					</div>
				) : rows.length === 0 ? (
					<div className="flex flex-col flex-1 justify-center items-center px-6 pb-6 text-center">
						{empty.doodle}
						<p className="mt-3 font-medium text-body text-fg-1">
							{empty.title}
						</p>
						<p className="mt-1 max-w-[260px] text-ui text-fg-2 text-pretty">
							{empty.body}
						</p>
					</div>
				) : (
					<ul key={active?.id} className="flex flex-col gap-1 pt-1">
						{rows.map((row, i) => (
							<BreakdownRowItem key={row.key} row={row} max={max} index={i} />
						))}
					</ul>
				)}
			</div>
		</section>
	);
}

function BreakdownRowItem({
	row,
	max,
	index,
}: {
	row: Row;
	max: number;
	index: number;
}) {
	const width = max > 0 ? Math.max(2, (row.views / max) * 100) : 0;
	// MotionConfig's reducedMotion setting does not stop width tweens.
	const reduce = useReducedMotion();
	// Percent and chevron wait for hover with a mouse; touch and keyboard
	// users get them up front.
	const reveal =
		"opacity-0 transition-opacity duration-150 ease-snap group-hover:opacity-100 group-focus-visible:opacity-100 [@media(hover:none)]:opacity-100";
	const content = (
		<>
			<motion.span
				aria-hidden="true"
				className="absolute inset-y-0 left-0 rounded-lg transition-colors duration-150 ease-snap bg-blue-9/10 group-hover:bg-blue-9/15 dark:bg-blue-9/15 dark:group-hover:bg-blue-9/25"
				initial={reduce ? false : { width: 0 }}
				animate={{ width: `${width}%` }}
				transition={
					reduce
						? { duration: 0 }
						: {
								duration: 0.6,
								delay: index * 0.035,
								ease: [0.3, 0.9, 0.4, 1],
							}
				}
			/>
			<span className="flex relative z-[1] flex-1 gap-2.5 items-center min-w-0">
				<span className="flex flex-shrink-0 justify-center items-center size-5">
					{row.icon}
				</span>
				<span className="truncate text-body text-fg-1">{row.label}</span>
				{row.onSelect && (
					<Icon
						icon={ChevronRight}
						size={14}
						className={clsx("shrink-0 text-fg-2", reveal)}
					/>
				)}
			</span>
			<span className="flex relative z-[1] flex-shrink-0 gap-2 items-baseline pl-3 tabular-nums">
				<span className={clsx("text-caption text-fg-2", reveal)}>
					{formatPercent(row.percentage)}
				</span>
				<span className="font-medium text-body text-fg-1">
					{formatCompact(row.views)}
				</span>
			</span>
		</>
	);

	const rowClass =
		"group relative flex items-center w-full h-10 px-3 rounded-lg text-left overflow-hidden";

	return (
		<li>
			{row.onSelect ? (
				<button
					type="button"
					onClick={row.onSelect}
					className={clsx(
						rowClass,
						"cursor-pointer outline-none focus-visible:shadow-[inset_0_0_0_2px_var(--app-accent)]",
					)}
					title={row.label}
				>
					{content}
				</button>
			) : (
				<div className={rowClass} title={row.label}>
					{content}
				</div>
			)}
		</li>
	);
}
