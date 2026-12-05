import type { LucideIcon, LucideProps } from "lucide-react";

export type IconProps = Omit<LucideProps, "ref"> & {
	icon: LucideIcon;
	size?: 12 | 14 | 16 | 20 | 24;
};

export function Icon({ icon: Glyph, size = 16, ...props }: IconProps) {
	return (
		<Glyph
			aria-hidden
			size={size}
			strokeWidth={1.5}
			absoluteStrokeWidth
			{...props}
		/>
	);
}
