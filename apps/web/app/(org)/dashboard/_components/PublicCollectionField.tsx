"use client";

import { Button, Switch } from "@cap/ui";
import clsx from "clsx";
import { Check, Copy, Globe } from "lucide-react";
import { useId } from "react";
import { Icon } from "@/components/app-ui/icon";
import { useCopyCollectionLink } from "@/lib/public-collection-client";

interface PublicCollectionFieldProps {
	kind: "folder" | "space";
	enabled: boolean;
	onChange: (enabled: boolean) => void;
	isPro: boolean;
	onUpgrade: () => void;
	collectionId?: string;
	disabled?: boolean;
}

export const PublicCollectionField = ({
	kind,
	enabled,
	onChange,
	isPro,
	onUpgrade,
	collectionId,
	disabled,
}: PublicCollectionFieldProps) => {
	const { copied, copy } = useCopyCollectionLink(collectionId);
	const id = useId();

	// Space settings show this beside the password card, so it takes the same
	// frame there. The folder dialogs list it as a plain row under the name.
	const framed = kind === "space";

	return (
		<div
			className={
				framed
					? "rounded-xl border border-app-line bg-app-surface"
					: "pt-4 border-t border-app-line"
			}
		>
			{/* The whole row is the label, so clicking the text toggles the switch. */}
			<label
				htmlFor={`${id}-switch`}
				className={clsx(
					"flex gap-3 justify-between items-center",
					framed && "p-3.5",
					disabled ? "cursor-not-allowed" : "cursor-pointer",
				)}
			>
				<span className="flex gap-3 items-start min-w-0">
					<Icon icon={Globe} size={16} className="mt-px shrink-0 text-fg-3" />
					<span className="flex flex-col min-w-0">
						<span className="flex gap-1.5 items-center">
							<span
								id={`${id}-label`}
								className="font-medium text-ui text-fg-1"
							>
								Public collection link
							</span>
							{!isPro && (
								<span className="inline-flex items-center px-1.5 h-[18px] font-medium rounded-full text-micro bg-app-accent-soft text-app-accent-text">
									Pro
								</span>
							)}
						</span>
						<span id={`${id}-desc`} className="text-caption text-fg-2">
							Anyone with the link can watch the public Caps in this {kind}.
						</span>
					</span>
				</span>
				<Switch
					id={`${id}-switch`}
					aria-labelledby={`${id}-label`}
					aria-describedby={`${id}-desc`}
					checked={enabled}
					disabled={disabled}
					onCheckedChange={(checked) => {
						if (checked && !isPro) {
							onUpgrade();
							return;
						}
						onChange(checked);
					}}
				/>
			</label>
			{enabled && collectionId && (
				<div className={framed ? "px-3.5 pb-3.5" : "pt-3"}>
					<Button
						type="button"
						size="sm"
						variant="gray"
						className="w-full"
						onClick={copy}
					>
						<Icon
							icon={copied ? Check : Copy}
							size={14}
							className={copied ? "text-app-accent-text" : undefined}
						/>
						{copied ? "Copied" : "Copy public link"}
					</Button>
				</div>
			)}
		</div>
	);
};
