"use client";

import { classNames } from "@cap/utils";

// Eight tones, each a -200 fill with -800 text (AA in light) and a muted -900
// fill with -200 text in dark. Full class names so Tailwind can see them.
const avatarTones = [
	"bg-blue-200 text-blue-800 dark:bg-blue-900/50 dark:text-blue-200",
	"bg-sky-200 text-sky-800 dark:bg-sky-900/50 dark:text-sky-200",
	"bg-teal-200 text-teal-800 dark:bg-teal-900/50 dark:text-teal-200",
	"bg-green-200 text-green-800 dark:bg-green-900/50 dark:text-green-200",
	"bg-lime-200 text-lime-800 dark:bg-lime-900/50 dark:text-lime-200",
	"bg-amber-200 text-amber-800 dark:bg-amber-900/50 dark:text-amber-200",
	"bg-violet-200 text-violet-800 dark:bg-violet-900/50 dark:text-violet-200",
	"bg-rose-200 text-rose-800 dark:bg-rose-900/50 dark:text-rose-200",
];

const avatarHairline =
	"shadow-[inset_0_0_0_1px_rgb(0_0_0/0.06)] dark:shadow-[inset_0_0_0_1px_rgb(255_255_255/0.08)]";

export interface AvatarProps {
	name: string | null | undefined;
	imageUrl?: string | null;
	className?: string;
	letterClass?: string;
	noFallback?: boolean;
}

export const Avatar: React.FC<AvatarProps> = ({
	name,
	imageUrl,
	className = "",
	letterClass = "text-xs",
}) => {
	if (imageUrl) {
		return (
			<img
				src={imageUrl}
				alt={name ?? "Avatar"}
				data-avatar=""
				className={classNames(
					"object-cover rounded-full size-4",
					avatarHairline,
					className,
				)}
				loading="lazy"
				referrerPolicy="no-referrer"
			/>
		);
	}

	const initial = Array.from(name?.trim() ?? "")[0]?.toUpperCase() || "A";
	const tone = avatarTones[(initial.codePointAt(0) ?? 0) % avatarTones.length];

	return (
		<div
			data-avatar=""
			className={classNames(
				"flex justify-center items-center rounded-full size-4",
				tone,
				avatarHairline,
				className,
			)}
		>
			<span className={classNames("font-medium", letterClass)}>{initial}</span>
		</div>
	);
};
