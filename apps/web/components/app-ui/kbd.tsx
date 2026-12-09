import { classNames } from "@cap/utils";
import type { HTMLAttributes } from "react";

export function Kbd({ className, ...props }: HTMLAttributes<HTMLElement>) {
	return (
		<kbd
			className={classNames(
				"inline-flex justify-center items-center px-1 h-[18px] font-sans font-medium rounded border border-b-2 min-w-[18px] text-micro border-app-line bg-app-surface text-fg-2",
				className,
			)}
			{...props}
		/>
	);
}
