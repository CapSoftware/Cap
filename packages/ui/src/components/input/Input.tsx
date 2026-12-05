import { classNames } from "@cap/utils";
import * as React from "react";

// Fields that make room for an overlaid icon (pl-9) or size themselves keep
// that under themes that restyle the field.
const OWN_PADDING = /(?:^|\s)(?:[\w-]+:)?p[lrxs]?-/;
const OWN_HEIGHT = /(?:^|\s)(?:[\w-]+:)?h-/;
const OWN_FILL = /(?:^|\s)bg-/;
const OWN_FRAME = /(?:^|\s)(?:border-0|rounded-)/;

export interface InputProps
	extends React.InputHTMLAttributes<HTMLInputElement> {}

const Input = React.forwardRef<HTMLInputElement, InputProps>(
	({ className, type, ...props }, ref) => {
		return (
			<input
				type={type}
				data-cap-input=""
				data-own-padding={OWN_PADDING.test(className ?? "") ? "" : undefined}
				data-own-size={OWN_HEIGHT.test(className ?? "") ? "" : undefined}
				data-own-fill={OWN_FILL.test(className ?? "") ? "" : undefined}
				data-own-frame={OWN_FRAME.test(className ?? "") ? "" : undefined}
				className={classNames(
					"flex px-4 w-full font-thin transition-all duration-200 text-[16px] md:text-[13px] text-gray-12 bg-gray-1 border-gray-4 outline-0 focus:bg-gray-2",
					"rounded-xl hover:bg-gray-2 autofill:bg-gray-1 hover:border-gray-5 h-[44px] placeholder:text-gray-8 border focus:border-gray-5",
					"file:border-0 file:bg-transparent file:text-sm file:font-medium disabled:pointer-events-none",
					"disabled:cursor-not-allowed disabled:bg-gray-2 disabled:text-gray-8 disabled:placeholder:text-gray-8 placeholder:transition-all",
					"ring-0 ring-gray-2 focus:ring-1 focus:ring-gray-12 focus:ring-offset-2 ring-offset-gray-3 hover:placeholder:text-gray-12 placeholder:duration-200",
					className,
				)}
				ref={ref}
				{...props}
			/>
		);
	},
);
Input.displayName = "Input";

export { Input };
