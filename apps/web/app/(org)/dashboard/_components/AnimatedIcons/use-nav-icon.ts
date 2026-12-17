import { useAnimation, useReducedMotion } from "motion/react";
import { type Ref, useImperativeHandle } from "react";

export interface NavIconHandle {
	startAnimation: () => void;
	stopAnimation: () => void;
}

export interface NavIconProps {
	size?: number;
	className?: string;
}

export function useNavIcon(ref: Ref<NavIconHandle>) {
	const controls = useAnimation();
	const reduced = useReducedMotion();
	useImperativeHandle(
		ref,
		() => ({
			startAnimation() {
				if (!reduced) void controls.start("animate");
			},
			stopAnimation() {
				if (!reduced) void controls.start("normal");
			},
		}),
		[controls, reduced],
	);
	return controls;
}
