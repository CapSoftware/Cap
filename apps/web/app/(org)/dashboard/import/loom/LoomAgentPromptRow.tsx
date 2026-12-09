"use client";

import { faTerminal } from "@fortawesome/free-solid-svg-icons/faTerminal";
import { useEffect, useId, useMemo, useRef, useState } from "react";
import { toast } from "sonner";
import { AppButton } from "@/components/app-ui/button";
import { FontAwesomeIcon } from "@/components/FontAwesomeIcon";
import { buildLoomAgentMigrationPrompt } from "@/lib/loom-agent-prompt";

export function LoomAgentPromptRow({
	organizationId,
	organizationName,
	userEmail,
}: {
	organizationId: string;
	organizationName: string;
	userEmail: string;
}) {
	const [expanded, setExpanded] = useState(false);
	const [copied, setCopied] = useState(false);
	const [origin, setOrigin] = useState("");
	const promptId = useId();
	const textAreaRef = useRef<HTMLTextAreaElement>(null);
	const resetTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

	useEffect(() => {
		setOrigin(window.location.origin);
		return () => {
			if (resetTimer.current) clearTimeout(resetTimer.current);
		};
	}, []);

	const prompt = useMemo(
		() =>
			buildLoomAgentMigrationPrompt({
				organizationId,
				organizationName,
				userEmail,
				origin,
			}),
		[organizationId, organizationName, userEmail, origin],
	);

	const copyPrompt = async () => {
		try {
			await navigator.clipboard.writeText(prompt);
			setCopied(true);
			if (resetTimer.current) clearTimeout(resetTimer.current);
			resetTimer.current = setTimeout(() => setCopied(false), 2000);
			toast.success("Prompt copied. Paste it into your agent.");
		} catch {
			setExpanded(true);
			requestAnimationFrame(() => textAreaRef.current?.select());
			toast.error("Couldn't copy automatically. The prompt is selected.");
		}
	};

	return (
		<div className="flex flex-col gap-4 p-5 rounded-xl border bg-app-surface border-app-line">
			<div className="flex flex-col gap-4 justify-between sm:flex-row sm:items-center">
				<div className="flex gap-4 items-start sm:items-center">
					<div className="flex flex-shrink-0 justify-center items-center rounded-lg size-10 bg-app-sunken text-fg-2">
						<FontAwesomeIcon className="size-4" icon={faTerminal} />
					</div>
					<div className="flex flex-col gap-1.5">
						<p className="font-medium text-ui text-fg-1">
							Hand it to your agent
						</p>
						<p className="text-caption text-fg-2">
							Copy a prompt with everything Claude Code, Codex or Cursor needs
							to run the whole migration with the Cap CLI.
						</p>
					</div>
				</div>
				<div className="flex flex-shrink-0 gap-2">
					<AppButton
						type="button"
						variant="secondary"
						className="[@media(pointer:coarse)]:h-10"
						aria-expanded={expanded}
						aria-controls={promptId}
						onClick={() => setExpanded((value) => !value)}
					>
						{expanded ? "Hide prompt" : "View prompt"}
					</AppButton>
					<AppButton
						type="button"
						variant="secondary"
						className="[@media(pointer:coarse)]:h-10"
						disabled={!origin}
						onClick={copyPrompt}
					>
						{copied ? "Copied" : "Copy prompt"}
					</AppButton>
				</div>
			</div>

			{expanded && (
				<textarea
					id={promptId}
					ref={textAreaRef}
					readOnly
					aria-label="Agent migration prompt"
					value={prompt}
					className="px-3 py-2.5 w-full h-72 font-mono rounded-lg border resize-y text-caption text-fg-1 bg-app-sunken border-app-line focus-ring"
				/>
			)}
		</div>
	);
}
