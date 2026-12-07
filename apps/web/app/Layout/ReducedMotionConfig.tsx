"use client";

import { MotionConfig as FramerMotionConfig } from "framer-motion";
import { MotionConfig } from "motion/react";
import type { PropsWithChildren } from "react";

// Honour the OS reduced-motion setting for every motion component: transforms
// and layout animations are skipped, opacity still fades. Both entry points are
// wrapped because the app imports from each, and a package manager can resolve
// them to separate copies with separate contexts.
export function ReducedMotionConfig({ children }: PropsWithChildren) {
	return (
		<FramerMotionConfig reducedMotion="user">
			<MotionConfig reducedMotion="user">{children}</MotionConfig>
		</FramerMotionConfig>
	);
}
