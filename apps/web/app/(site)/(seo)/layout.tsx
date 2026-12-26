import type { PropsWithChildren } from "react";

// A failed GitHub star lookup hides the count until the page regenerates.
export const revalidate = 3600;

export default function SeoLayout({ children }: PropsWithChildren) {
	return children;
}
