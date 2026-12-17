"use client";

import { Upload } from "lucide-react";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { RecorderActions } from "../../_components/recorder-actions";
import { UploadCapButton } from "./UploadCapButton";

export const EmptyCapState = () => (
	<div className="flex flex-col flex-1 justify-center items-center px-4 py-12 w-full min-h-[60vh] text-center">
		<h2 className="text-title text-fg-1">Record your first Cap</h2>
		<p className="mt-1.5 max-w-md text-body text-fg-2 text-pretty">
			Record your screen and camera, then share a link anyone can watch.
		</p>
		<RecorderActions>
			<UploadCapButton
				renderTrigger={(onClick) => (
					<AppButton variant="secondary" size="lg" onClick={onClick}>
						<Icon icon={Upload} size={16} className="text-fg-2" />
						Upload or import
					</AppButton>
				)}
			/>
		</RecorderActions>
	</div>
);
