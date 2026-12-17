"use client";

import { motion } from "motion/react";
import { forwardRef } from "react";
import {
	type NavIconHandle,
	type NavIconProps,
	useNavIcon,
} from "./use-nav-icon";

const CodeIcon = forwardRef<NavIconHandle, NavIconProps>(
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
				<motion.polyline
					points="16 18 22 12 16 6"
					variants={{
						normal: { x: 0 },
						animate: { x: 2 },
					}}
					transition={{
						type: "spring",
						stiffness: 300,
						damping: 15,
					}}
					animate={controls}
				/>
				<motion.polyline
					points="8 6 2 12 8 18"
					variants={{
						normal: { x: 0 },
						animate: { x: -2 },
					}}
					transition={{
						type: "spring",
						stiffness: 300,
						damping: 15,
					}}
					animate={controls}
				/>
			</svg>
		);
	},
);

CodeIcon.displayName = "CodeIcon";

export default CodeIcon;
