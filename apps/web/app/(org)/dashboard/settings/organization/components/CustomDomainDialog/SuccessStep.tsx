import { useEffect, useRef } from "react";

export default function SuccessStep({ domain }: { domain: string }) {
	const heading = useRef<HTMLHeadingElement>(null);
	useEffect(() => {
		heading.current?.focus();
	}, []);

	return (
		<div className="py-8 space-y-1 text-center">
			<h3
				ref={heading}
				tabIndex={-1}
				className="font-medium break-words text-title-sm text-fg-1"
			>
				{domain} is verified
			</h3>
			<p className="text-body text-fg-2">Share links now use this domain.</p>
		</div>
	);
}
