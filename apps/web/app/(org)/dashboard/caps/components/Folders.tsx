"use client";

import React, { useImperativeHandle } from "react";
import { Fit, Layout, useRive } from "@/lib/rive";
import { useTheme } from "../../Contexts";

export interface FolderHandle {
	play: (animationName: string) => void;
	stop: () => void;
}

interface AllFoldersProps {
	color: "normal" | "blue" | "red" | "yellow";
	className?: string;
}

export const AllFolders = React.forwardRef<FolderHandle, AllFoldersProps>(
	(props, ref) => {
		const { theme } = useTheme();

		const artboard =
			theme === "dark" && props.color === "normal"
				? "folder"
				: props.color === "blue"
					? "folder-blue"
					: props.color === "red"
						? "folder-red"
						: props.color === "yellow"
							? "folder-yellow"
							: "folder-dark";
		const { rive, RiveComponent: AllFoldersRive } = useRive({
			src: "/rive/dashboard.riv",
			artboard,
			animations: "idle",
			autoplay: false,
			layout: new Layout({
				fit: Fit.Contain,
			}),
		});

		useImperativeHandle(
			ref,
			() => ({
				play: (animationName: string) => {
					if (!rive) return;
					rive.play(animationName);
				},
				stop: () => {
					if (!rive) return;
					rive.stop();
				},
			}),
			[rive],
		);

		return (
			<AllFoldersRive key={theme + props.color} className={props.className} />
		);
	},
);
