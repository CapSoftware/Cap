"use client";

import { Download, Monitor } from "lucide-react";
import Link from "next/link";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { ChromeRecorderButton } from "@/components/ChromeRecorderButton";
import { UploadCapButton } from "./UploadCapButton";
import { WebRecorderDialog } from "./web-recorder-dialog/web-recorder-dialog";

export const EmptyCapState = () => (
	<div className="flex flex-col flex-1 justify-center items-center px-4 py-12 w-full min-h-[60vh] text-center">
		<h2 className="text-title text-fg-1">Record your first Cap</h2>
		<p className="mt-1.5 max-w-md text-body text-fg-2 text-pretty">
			Record your screen and camera, then share a link anyone can watch.
		</p>
		<div className="flex flex-col gap-2 justify-center items-stretch mt-6 w-full max-w-xs sm:flex-row sm:flex-wrap sm:items-center sm:w-auto sm:max-w-none [&>*]:w-full sm:[&>*]:w-auto">
			<WebRecorderDialog
				trigger={
					<AppButton variant="primary" size="lg">
						<Icon icon={Monitor} size={16} />
						Record in browser
					</AppButton>
				}
			/>
			<AppButton asChild variant="secondary" size="lg">
				<Link href="/download">
					<Icon icon={Download} size={16} className="text-fg-2" />
					Download Cap
				</Link>
			</AppButton>
			<ChromeRecorderButton variant="secondary" size="lg" />
			<UploadCapButton size="lg" />
		</div>
	</div>
);
