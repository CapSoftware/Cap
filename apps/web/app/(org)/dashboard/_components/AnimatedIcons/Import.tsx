"use client";

import { motion } from "motion/react";
import { forwardRef } from "react";
import {
	type NavIconHandle,
	type NavIconProps,
	useNavIcon,
} from "./use-nav-icon";

const ImportIcon = forwardRef<
	NavIconHandle,
	NavIconProps & { variant?: "upload" | "queue" }
>(({ className, size = 28, variant = "upload" }, ref) => {
	const controls = useNavIcon(ref);
	const queue = variant === "queue";
	return (
		<svg
			aria-hidden="true"
			className={className}
			xmlns="http://www.w3.org/2000/svg"
			width={size}
			height={size}
			viewBox="0 0 24 24"
			fill="none"
			stroke="currentColor"
			strokeWidth="1.75"
			strokeLinecap="round"
			strokeLinejoin="round"
		>
			<path
				d={
					queue
						? "M3 6h8M3 12h8M3 18h8"
						: "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"
				}
			/>
			<motion.path
				d={queue ? "M14 10l4-4 4 4M18 6v12" : "M7 8l5-5 5 5M12 3v12"}
				variants={{ normal: { y: 0 }, animate: { y: -1.5 } }}
				transition={{ type: "spring", stiffness: 400, damping: 24 }}
				animate={controls}
			/>
		</svg>
	);
});

ImportIcon.displayName = "ImportIcon";

export default ImportIcon;
