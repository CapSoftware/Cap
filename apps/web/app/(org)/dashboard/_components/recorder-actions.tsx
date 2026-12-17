"use client";

import type { ReactNode } from "react";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { useRecorderOptions } from "./use-recorder-options";

export function RecorderActions({ children }: { children?: ReactNode }) {
	const { recorders, installs, app } = useRecorderOptions();
	return (
		<>
			<div className="flex flex-col gap-2 justify-center items-stretch mx-auto mt-5 w-full max-w-xs sm:flex-row sm:flex-wrap sm:items-center sm:max-w-none">
				{recorders.map((recorder, index) => (
					<AppButton
						key={recorder.id}
						variant={index === 0 ? "primary" : "secondary"}
						size="lg"
						onClick={recorder.open}
					>
						<Icon icon={recorder.icon} size={16} />
						{recorder.label}
					</AppButton>
				))}
				{children}
			</div>
			{installs.length > 0 && (
				<div className="mt-3 flex flex-wrap items-center justify-center gap-1">
					{installs.map((install) => (
						<AppButton key={install.id} asChild variant="ghost">
							<a href={install.href} target="_blank" rel="noopener noreferrer">
								<Icon icon={install.icon} size={14} />
								{install.label}
							</a>
						</AppButton>
					))}
					{installs.some(({ id }) => id === "desktop") && (
						<AppButton variant="ghost" onClick={app.open}>
							{app.label}
						</AppButton>
					)}
				</div>
			)}
		</>
	);
}
