"use client";

import React, { useImperativeHandle } from "react";
import { Fit, Layout, type RiveFile, useRive } from "@/lib/rive";

export interface FolderHandle {
	play: (animationName: string) => void;
	stop: () => void;
}

export const NormalFolder = React.forwardRef<
	FolderHandle,
	{ riveFile: RiveFile | undefined }
>((props, ref) => {
	// The mid-grey folder reads on both grounds; the light one glares in dark.
	const { rive, RiveComponent: NormalFolderRive } = useRive({
		riveFile: props.riveFile,
		artboard: "folder-dark",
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

	return <NormalFolderRive className="w-[50px] h-[50px]" />;
});

export const BlueFolder = React.forwardRef<
	FolderHandle,
	{ riveFile: RiveFile | undefined }
>((props, ref) => {
	const { rive, RiveComponent: BlueFolderRive } = useRive({
		riveFile: props.riveFile,
		artboard: "folder-blue",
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

	return <BlueFolderRive className="w-[50px] h-[50px]" />;
});

export const RedFolder = React.forwardRef<
	FolderHandle,
	{ riveFile: RiveFile | undefined }
>((props, ref) => {
	const { rive, RiveComponent: RedFolderRive } = useRive({
		riveFile: props.riveFile,
		artboard: "folder-red",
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

	return <RedFolderRive className="w-[50px] h-[50px]" />;
});

export const YellowFolder = React.forwardRef<
	FolderHandle,
	{ riveFile: RiveFile | undefined }
>((props, ref) => {
	const { rive, RiveComponent: YellowFolderRive } = useRive({
		riveFile: props.riveFile,
		artboard: "folder-yellow",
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

	return <YellowFolderRive className="w-[50px] h-[50px]" />;
});

interface AllFoldersProps {
	color: "normal" | "blue" | "red" | "yellow";
	className?: string;
}

export const AllFolders = React.forwardRef<FolderHandle, AllFoldersProps>(
	(props, ref) => {
		const artboard =
			props.color === "normal" ? "folder-dark" : `folder-${props.color}`;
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

		return <AllFoldersRive key={props.color} className={props.className} />;
	},
);
