import clsx from "clsx";

// One row height for every recorder control: 36px, 40px on touch. The
// select primitive joins classes without merging them, so the overrides
// that collide with its default variant are marked important.
export const deviceRowClassName =
	"relative flex flex-row items-center w-full gap-2 !h-9 [@media(pointer:coarse)]:!h-10 !pl-2.5 rounded-lg border !border-app-line !bg-transparent hover:!bg-app-hover !text-fg-1 text-ui font-normal overflow-hidden transition-colors duration-150 ease-snap disabled:!text-fg-3 [&>svg]:hidden";

export type DeviceStatus = "on" | "off" | "blocked";

export const devicePillClassName = (status: DeviceStatus, inert = false) =>
	clsx(
		"inline-flex shrink-0 justify-center items-center px-2 h-6 min-w-9 rounded-md text-caption font-medium transition-colors duration-150 ease-snap focus-ring",
		inert ? "cursor-default" : "cursor-pointer",
		status === "on" && "bg-app-accent-soft text-app-accent-text",
		status === "off" && "bg-app-sunken text-fg-2",
		status === "blocked" && "bg-app-danger-soft text-app-danger-text",
		!inert && status === "off" && "hover:text-fg-1",
	);
