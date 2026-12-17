"use client";

import { motion, type Variants } from "motion/react";
import { forwardRef } from "react";
import {
	type NavIconHandle,
	type NavIconProps,
	useNavIcon,
} from "./use-nav-icon";

const variants: Variants = {
	normal: {
		pathLength: 1,
		opacity: 1,
	},
	animate: {
		pathLength: [0, 1],
		opacity: [0, 1],
		transition: {
			delay: 0.15,
			duration: 0.3,
			opacity: { delay: 0.1 },
		},
	},
};

const ChartLineIcon = forwardRef<NavIconHandle, NavIconProps>(
	({ className, size = 28 }, ref) => {
		const controls = useNavIcon(ref);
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
				<path d="M3 3v16a2 2 0 0 0 2 2h16" />
				<motion.path
					d="m7 13 3-3 4 4 5-5"
					variants={variants}
					animate={controls}
				/>
			</svg>
		);
	},
);

ChartLineIcon.displayName = "ChartLineIcon";

export default ChartLineIcon;
