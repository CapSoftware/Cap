import type { NavIconProps } from "./use-nav-icon";

export default function CapIcon({ className, size = 28 }: NavIconProps) {
	return (
		<svg
			aria-hidden="true"
			className={className}
			width={size}
			height={size}
			viewBox="0 0 24 24"
			fill="none"
			stroke="currentColor"
			strokeWidth="1.75"
			xmlns="http://www.w3.org/2000/svg"
		>
			<circle cx="12" cy="12" r="9.5" />
			<circle
				cx="12"
				cy="12"
				r="5.5"
				fill="currentColor"
				opacity={0.78}
				stroke="none"
			/>
		</svg>
	);
}
