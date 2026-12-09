"use client";

import { Button } from "@cap/ui";
import clsx from "clsx";
import { ChevronDown, Download, MonitorIcon } from "lucide-react";
import { AnimatePresence, motion, useReducedMotion } from "motion/react";
import { useCallback, useEffect, useId, useRef, useState } from "react";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { ChromeRecorderButton } from "@/components/ChromeRecorderButton";
import { FREE_PLAN_MAX_RECORDING_MS } from "../components/web-recorder-dialog/web-recorder-constants";
import { WebRecorderDialog } from "../components/web-recorder-dialog/web-recorder-dialog";

export const RecordVideoPage = () => {
	const checkingRef = useRef<ReturnType<typeof setTimeout> | null>(null);

	const openDesktop = useCallback(() => {
		let handled = false;
		const onChange = () => {
			handled = true;
			document.removeEventListener("visibilitychange", onChange);
			window.removeEventListener("pagehide", onChange);
			window.removeEventListener("blur", onChange);
		};
		document.addEventListener("visibilitychange", onChange, { once: true });
		window.addEventListener("pagehide", onChange, { once: true });
		window.addEventListener("blur", onChange, { once: true });

		window.location.href = "cap-desktop://";

		if (checkingRef.current) clearTimeout(checkingRef.current);
		checkingRef.current = setTimeout(() => {
			if (!handled && document.visibilityState === "visible") {
				document.removeEventListener("visibilitychange", onChange);
				window.removeEventListener("pagehide", onChange);
				window.removeEventListener("blur", onChange);
				window.location.assign("/download");
			}
		}, 1500);
	}, []);

	// Desktop app and extension can't run on phones and tablets. Start with
	// them shown so desktop never flashes without them.
	const [coarsePointer, setCoarsePointer] = useState(false);
	useEffect(() => {
		const query = window.matchMedia("(pointer: coarse)");
		const update = () => setCoarsePointer(query.matches);
		update();
		query.addEventListener("change", update);
		return () => query.removeEventListener("change", update);
	}, []);

	return (
		<div
			className="flex flex-col flex-1 items-center w-full"
			style={{ scrollbarGutter: "stable" }}
		>
			<div className="px-5 pt-12 pb-10 w-full text-center sm:pt-20">
				<div className="mx-auto w-full max-w-[560px] min-w-0">
					<p className="mx-auto max-w-md text-body text-fg-2">
						Record your screen, camera or both. Your link is ready when you
						stop.
					</p>
					<div className="flex flex-col gap-2 items-stretch mt-5 w-full sm:flex-row sm:flex-wrap sm:justify-center sm:items-center">
						<WebRecorderDialog
							trigger={
								<AppButton
									variant="primary"
									className="w-full h-10 sm:w-auto sm:h-8"
								>
									<Icon icon={MonitorIcon} size={16} />
									Record in browser
								</AppButton>
							}
						/>
						{!coarsePointer && (
							<>
								<Button
									onClick={openDesktop}
									variant="gray"
									size="md"
									className="w-full sm:w-auto"
								>
									<Icon icon={Download} size={16} className="text-fg-3" />
									Open Cap Desktop
								</Button>
								<ChromeRecorderButton
									size="md"
									variant="gray"
									className="w-full sm:w-auto"
								/>
							</>
						)}
					</div>
					<FaqAccordion />
				</div>
			</div>
		</div>
	);
};

const FaqAccordion = () => {
	const freeMinutes = Math.floor(FREE_PLAN_MAX_RECORDING_MS / 60000);
	const items = [
		{
			id: "what-is-cap",
			q: "What is a Cap?",
			a: "A Cap is a quick video recording of your screen, camera, or both that you can share instantly with a link.",
		},
		{
			id: "how-it-works",
			q: "How does it work?",
			a: "On compatible browsers, your capture uploads in the background while you record. Otherwise it records first and uploads immediately after you stop, so your link is ready right away.",
		},
		{
			id: "browsers",
			q: "Which browsers are recommended?",
			a: "We recommend Google Chrome or other Chromium‑based browsers for the most reliable recording and upload behavior. Most modern browsers are supported, but capabilities can vary.",
		},
		{
			id: "pip",
			q: "How do I keep my webcam visible?",
			a: "On compatible browsers, selecting a camera opens a picture‑in‑picture window that’s captured when you record fullscreen. We recommend recording fullscreen to keep it on top. If PiP capture isn’t supported, your camera stays within the Cap recorder tab.",
		},
		{
			id: "what-can-i-record",
			q: "What can I record?",
			a: "You can record your entire screen, a specific window, a browser tab, or just your camera.",
		},
		{
			id: "system-audio",
			q: "Can I record system audio?",
			a: "Browsers limit system‑wide audio capture. We recommend using Cap Desktop for best results.",
		},
		{
			id: "install",
			q: "Do I need to install the app?",
			a: `No. You can record in your browser. For longer recordings, system audio, and advanced editing, use Cap Desktop. The Free plan supports up to ${freeMinutes} minutes per recording in the browser.`,
		},
	];

	return (
		<div className="mt-10 text-left">
			<div className="w-full min-w-0 rounded-xl border divide-y border-app-line divide-app-line bg-app-surface">
				{items.map((it) => (
					<AccordionItem key={it.id} title={it.q} content={it.a} />
				))}
			</div>
		</div>
	);
};

const AccordionItem = ({
	title,
	content,
}: {
	title: string;
	content: string;
}) => {
	const [open, setOpen] = useState(false);
	const contentId = useId();
	const headerId = useId();
	const reduceMotion = useReducedMotion();

	return (
		<div className="p-1 w-full">
			<button
				id={headerId}
				aria-controls={contentId}
				aria-expanded={open}
				onClick={() => setOpen((v) => !v)}
				type="button"
				className="flex gap-3 justify-between items-center px-3 w-full h-11 text-left rounded-lg transition-colors duration-150 ease-snap hover:bg-app-hover focus-ring"
			>
				<span className="font-medium text-ui text-fg-1">{title}</span>
				<ChevronDown
					aria-hidden
					strokeWidth={1.5}
					className={clsx(
						"transition-transform duration-150 size-4 shrink-0 text-fg-3 ease-snap motion-reduce:transition-none",
						open && "rotate-180",
					)}
				/>
			</button>
			<AnimatePresence initial={false}>
				{open && (
					<motion.section
						id={contentId}
						aria-labelledby={headerId}
						initial={{ opacity: 0, height: 0 }}
						animate={{ opacity: 1, height: "auto" }}
						exit={{ opacity: 0, height: 0 }}
						transition={{ duration: reduceMotion ? 0 : 0.18 }}
						className="overflow-hidden w-full"
					>
						<p className="px-3 pt-1 pb-3 text-ui text-fg-2 text-pretty">
							{content}
						</p>
					</motion.section>
				)}
			</AnimatePresence>
		</div>
	);
};
