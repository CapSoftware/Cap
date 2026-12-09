"use client";

import { Check, Copy, Eye, EyeOff } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import { toast } from "sonner";
import { Icon } from "@/components/app-ui/icon";

const iconButtonClass =
	"inline-flex shrink-0 justify-center items-center rounded-lg transition-colors duration-150 ease-snap size-8 text-fg-2 hover:bg-app-hover hover:text-fg-1 focus-ring [@media(pointer:coarse)]:size-10";

export function ApiKeyDisplay({
	label,
	value,
	sensitive = false,
}: {
	label: string;
	value: string;
	sensitive?: boolean;
}) {
	const [visible, setVisible] = useState(!sensitive);
	const [copied, setCopied] = useState(false);
	const copiedTimeout = useRef<ReturnType<typeof setTimeout> | null>(null);
	const labelId = useId();

	useEffect(
		() => () => {
			if (copiedTimeout.current) clearTimeout(copiedTimeout.current);
		},
		[],
	);

	const handleCopy = async () => {
		try {
			await navigator.clipboard.writeText(value);
			setCopied(true);
			toast.success("Key copied");
			if (copiedTimeout.current) clearTimeout(copiedTimeout.current);
			copiedTimeout.current = setTimeout(() => setCopied(false), 2000);
		} catch {
			setVisible(true);
			toast.error("Couldn't copy. Select the key and copy it.");
		}
	};

	const displayValue = visible
		? value
		: `${value.slice(0, 8)}${"•".repeat(20)}`;

	return (
		<div className="flex flex-col gap-1.5">
			<p id={labelId} className="font-medium text-caption text-fg-1">
				{label}
			</p>
			<div className="flex gap-1 items-center">
				<code className="flex-1 px-3 py-2 font-mono truncate rounded-lg select-all text-caption bg-app-sunken text-fg-1">
					{displayValue}
				</code>
				{sensitive && (
					<button
						type="button"
						onClick={() => setVisible(!visible)}
						aria-label={visible ? "Hide key" : "Show key"}
						aria-pressed={visible}
						aria-describedby={labelId}
						className={iconButtonClass}
					>
						<Icon icon={visible ? EyeOff : Eye} size={16} />
					</button>
				)}
				<button
					type="button"
					onClick={handleCopy}
					aria-label={copied ? "Copied" : `Copy ${label}`}
					className={iconButtonClass}
				>
					{copied ? (
						<Icon icon={Check} size={16} className="text-green-11" />
					) : (
						<Icon icon={Copy} size={16} />
					)}
				</button>
			</div>
		</div>
	);
}
