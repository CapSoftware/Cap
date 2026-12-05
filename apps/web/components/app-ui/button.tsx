import { classNames } from "@cap/utils";
import { Slot } from "@radix-ui/react-slot";
import { cva, type VariantProps } from "class-variance-authority";
import { type ButtonHTMLAttributes, forwardRef } from "react";

export const appButtonVariants = cva(
	"inline-flex shrink-0 items-center justify-center gap-1.5 whitespace-nowrap rounded-lg font-medium text-ui select-none transition-[background-color,border-color,color,box-shadow,transform] duration-150 ease-snap active:scale-[0.97] focus-visible:outline-none focus-visible:shadow-app-ring disabled:pointer-events-none disabled:opacity-50 motion-reduce:active:scale-100",
	{
		variants: {
			variant: {
				primary:
					"bg-app-accent text-white shadow-[inset_0_1px_0_rgba(255,255,255,0.18),0_1px_2px_rgba(0,0,0,0.12)] hover:bg-app-accent-hover",
				secondary:
					"border border-app-line-strong bg-app-surface text-fg-1 hover:bg-app-sunken active:bg-app-press",
				ghost:
					"text-fg-2 hover:bg-app-hover hover:text-fg-1 active:bg-app-press",
				dark: "bg-gray-12 text-gray-1 hover:opacity-90",
				danger: "bg-[#e5484d] text-white hover:bg-[#dc3e42]",
			},
			size: {
				sm: "h-7 px-2.5",
				md: "h-8 px-3",
				lg: "h-10 px-4 text-body",
			},
			square: {
				true: "px-0",
			},
		},
		compoundVariants: [
			{ square: true, size: "sm", className: "w-7" },
			{ square: true, size: "md", className: "w-8" },
			{ square: true, size: "lg", className: "w-10" },
		],
		defaultVariants: { variant: "secondary", size: "md" },
	},
);

export type AppButtonProps = ButtonHTMLAttributes<HTMLButtonElement> &
	VariantProps<typeof appButtonVariants> & { asChild?: boolean };

export const AppButton = forwardRef<HTMLButtonElement, AppButtonProps>(
	(
		{ className, variant, size, square, asChild, type = "button", ...props },
		ref,
	) => {
		const Comp = asChild ? Slot : "button";
		return (
			<Comp
				ref={ref}
				type={asChild ? undefined : type}
				className={classNames(
					appButtonVariants({ variant, size, square }),
					className,
				)}
				{...props}
			/>
		);
	},
);
AppButton.displayName = "AppButton";
