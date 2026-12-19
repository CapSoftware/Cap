"use client";

import { classNames } from "@cap/utils/helpers";
import {
	ArrowUp,
	AudioLines,
	CalendarDays,
	MessageCircleQuestion,
	NotebookText,
} from "lucide-react";
import type { ReactNode } from "react";
import { CapLogoMark, LucideSearch } from "../demo/capIcons";
import { TrafficLights, WindowsCaptionControls } from "../demo/chrome";
import { useIsWindowsDemo } from "../demo/platform";
import { copyOf, NOTES_COPY } from "./copy";
import { CANVAS, clamp01, lerp, type Scene, Showcase, seg, TONES } from "./kit";
import { Cursor, Ripple } from "./subjects";

export { CANVAS };

const SURFACE = { x: 70, y: 34, w: 900, h: 470 } as const;
const WINDOW = { x: 28, y: 24, w: 844, h: 422 } as const;
const PROMPT = { x: 584, y: 14, w: 300 } as const;
const TAKE_NOTES = { x: 828, y: 43 } as const;

const ROSE = TONES.notes;
const INK = "#1C1C1C";

const TITLE = "Ledgerly launch sync";

const SPEAKERS = {
	me: { name: "Me", color: ROSE.ink },
	maya: { name: "Maya", color: "#2563EB" },
	leo: { name: "Leo", color: "#7C3AED" },
} as const;

type Speaker = keyof typeof SPEAKERS;

const LINES: { at: number; who: Speaker; text: string }[] = [
	{
		at: 4,
		who: "me",
		text: "Quick one today. Are we still on for the launch on the 14th?",
	},
	{
		at: 9,
		who: "maya",
		text: "Yes, as long as QA signs off on the invoice flow by Monday.",
	},
	{ at: 15, who: "leo", text: "QA is nearly done. Two small bugs left." },
	{
		at: 21,
		who: "me",
		text: "Great. Maya, can you send the onboarding emails by Friday?",
	},
	{ at: 26, who: "maya", text: "Sure, they'll be ready Friday." },
	{
		at: 31,
		who: "leo",
		text: "I'll update the pricing page once the copy lands.",
	},
];

const RECORD_AT = 1500;
const MEETING_SPEED = 6;

const appearAt = (seconds: number) =>
	RECORD_AT + (seconds / MEETING_SPEED) * 1000;

const clock = (seconds: number) =>
	`${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, "0")}`;

const typed = (text: string, k: number) =>
	text.slice(0, Math.round(text.length * clamp01(k)));

const Caret = ({ k }: { k: number }) =>
	k > 0 && k < 1 ? (
		<span className="ml-px inline-block h-[0.95em] w-[1.5px] translate-y-[2px] bg-current" />
	) : null;

const Stamp = ({ seconds, active }: { seconds: number; active?: boolean }) => (
	<span
		className="ht-pop-in ml-1.5 inline-flex h-[19px] translate-y-[-1px] items-center rounded-full px-1.5 align-middle text-[11px] tabular-nums transition-[background-color,color,transform] duration-200"
		style={{
			background: active ? ROSE.accent : ROSE.wash,
			color: active ? "#FFFFFF" : ROSE.ink,
			transform: active ? "scale(1.08)" : "none",
		}}
	>
		{clock(seconds)}
	</span>
);

const Surface = ({ children }: { children: ReactNode }) => (
	<div
		className="absolute overflow-hidden rounded-[22px] shadow-[0_0_0_1px_rgba(150,30,60,0.06)]"
		style={{
			left: SURFACE.x,
			top: SURFACE.y,
			width: SURFACE.w,
			height: SURFACE.h,
			background:
				"radial-gradient(120% 90% at 0% 0%, #FFDCE3 0%, transparent 60%), radial-gradient(110% 100% at 100% 100%, #FFE3D6 0%, transparent 55%), linear-gradient(135deg, #FFF0F2 0%, #FFEDE6 100%)",
		}}
	>
		{children}
	</div>
);

const SidebarItem = ({
	title,
	meta,
	active,
	recording,
}: {
	title: string;
	meta: string;
	active?: boolean;
	recording?: boolean;
}) => (
	<div
		className={classNames(
			"rounded-[9px] px-2.5 py-2",
			active && "bg-white shadow-[0_0_0_1px_rgba(17,17,17,0.05)]",
		)}
	>
		<div className="truncate text-[13px] leading-tight text-[#1C1C1C]">
			{title}
		</div>
		<div className="mt-1 flex items-center gap-1.5 text-[11.5px] leading-none text-[#8F8F8F]">
			{recording ? (
				<span className="relative flex size-1.5">
					<span className="absolute inline-flex size-full motion-safe:animate-ping rounded-full bg-[#F43F5E] opacity-60" />
					<span className="relative inline-flex size-1.5 rounded-full bg-[#F43F5E]" />
				</span>
			) : null}
			{meta}
		</div>
	</div>
);

const Sidebar = ({ recording }: { recording: boolean }) => {
	const windows = useIsWindowsDemo();
	return (
		<div className="flex w-[196px] shrink-0 flex-col border-r border-[#F0E8EA] bg-[#F8F5F6]">
			<div className="flex h-11 items-center px-4">
				{windows ? (
					<span className="flex items-center gap-2 text-[12.5px] text-[#1C1C1C]">
						<CapLogoMark className="size-3.5" />
						Notes
					</span>
				) : (
					<TrafficLights size={11} />
				)}
			</div>
			<div className="mx-3 flex h-8 items-center gap-2 rounded-[8px] bg-white/80 px-2.5 text-[12.5px] text-[#9A9A9A] shadow-[inset_0_0_0_1px_rgba(17,17,17,0.06)]">
				<LucideSearch className="size-3.5" />
				Search notes
			</div>
			<div className="mt-4 px-4 text-[11.5px] text-[#9A9A9A]">Today</div>
			<div className="mt-1.5 flex flex-col gap-0.5 px-2">
				<SidebarItem
					title={TITLE}
					meta="10:00 · Zoom"
					active
					recording={recording}
				/>
				<SidebarItem title="Design review" meta="9:15 · Google Meet" />
			</div>
			<div className="mt-4 px-4 text-[11.5px] text-[#9A9A9A]">Yesterday</div>
			<div className="mt-1.5 flex flex-col gap-0.5 px-2">
				<SidebarItem title="Acme intro call" meta="16:30 · Teams" />
				<SidebarItem title="1:1 with Sam" meta="11:00 · FaceTime" />
				<SidebarItem title="Hiring sync" meta="9:30 · Slack huddle" />
			</div>
		</div>
	);
};

type Tab = "notes" | "summary" | "transcript";

const TABS: { key: Tab; label: string }[] = [
	{ key: "notes", label: "My notes" },
	{ key: "summary", label: "Summary" },
	{ key: "transcript", label: "Transcript" },
];

const NotesWindow = ({
	tab,
	recording,
	dock,
	children,
}: {
	tab: Tab;
	recording: boolean;
	dock: ReactNode;
	children: ReactNode;
}) => {
	const windows = useIsWindowsDemo();
	return (
		<div
			className="absolute flex overflow-hidden rounded-[14px] bg-white shadow-[0_0_0_1px_rgba(17,17,17,0.07),0_30px_60px_-30px_rgba(150,40,60,0.45)]"
			style={{
				left: WINDOW.x,
				top: WINDOW.y,
				width: WINDOW.w,
				height: WINDOW.h,
			}}
		>
			<Sidebar recording={recording} />
			<div className="relative flex min-w-0 flex-1 flex-col">
				{windows ? (
					<div className="absolute right-0 top-0 flex h-8">
						<WindowsCaptionControls />
					</div>
				) : null}
				<div className="px-8 pt-5">
					<div className="text-[22px] font-medium leading-[1.25] tracking-[-0.02em] text-[#1C1C1C]">
						{TITLE}
					</div>
					<div className="mt-1.5 flex items-center gap-2 text-[12.5px] text-[#8F8F8F]">
						<CalendarDays className="size-3.5" />
						<span>Today, 10:00</span>
						<span aria-hidden="true">·</span>
						<span>Zoom</span>
						<span className="ml-1 rounded-full bg-[#F4F4F5] px-2 py-0.5 text-[11.5px] text-[#5F5F5F]">
							General meeting
						</span>
					</div>
					<div className="mt-3.5 flex gap-1">
						{TABS.map((item) => (
							<span
								key={item.key}
								className={classNames(
									"flex h-7 items-center rounded-full px-3 text-[12.5px] transition-colors duration-300",
									item.key === tab
										? "bg-[#F1F1F3] text-[#1C1C1C]"
										: "text-[#8F8F8F]",
								)}
							>
								{item.label}
							</span>
						))}
					</div>
				</div>
				<div className="relative min-h-0 flex-1 overflow-hidden px-8 pt-3">
					{children}
				</div>
				<div className="flex h-[58px] shrink-0 items-center justify-center">
					{dock}
				</div>
			</div>
		</div>
	);
};

const Pill = ({ children }: { children: ReactNode }) => (
	<div className="flex h-10 items-center gap-2.5 rounded-full bg-white px-2 shadow-[0_0_0_1px_rgba(17,17,17,0.07),0_10px_24px_-14px_rgba(17,17,17,0.35)]">
		{children}
	</div>
);

const Levels = ({ t }: { t: number }) => (
	<span className="flex h-4 items-center gap-[3px]">
		{[0, 1, 2, 3].map((i) => (
			<span
				key={i}
				className="w-[3px] rounded-full bg-[#F43F5E]"
				style={{
					height: `${30 + 70 * Math.abs(Math.sin(t / 140 + i * 1.3))}%`,
				}}
			/>
		))}
	</span>
);

const RecordDock = ({ t }: { t: number }) => {
	if (t < RECORD_AT) {
		return (
			<Pill>
				<span className="flex h-7 items-center gap-2 rounded-full bg-[#1C1C1C] px-3 text-[12.5px] text-white">
					<span className="size-2 rounded-full bg-[#F43F5E]" />
					Record Zoom
				</span>
			</Pill>
		);
	}
	const seconds = ((t - RECORD_AT) / 1000) * MEETING_SPEED;
	return (
		<Pill>
			<span className="relative ml-1.5 flex size-2">
				<span className="absolute inline-flex size-full motion-safe:animate-ping rounded-full bg-[#F43F5E] opacity-60" />
				<span className="relative inline-flex size-2 rounded-full bg-[#F43F5E]" />
			</span>
			<span className="w-8 text-[12.5px] tabular-nums text-[#1C1C1C]">
				{clock(seconds)}
			</span>
			<Levels t={t} />
			<span className="flex h-7 items-center rounded-full bg-[#F1F1F3] px-3 text-[12.5px] text-[#1C1C1C]">
				Stop
			</span>
		</Pill>
	);
};

const TranscriptRows = ({
	t,
	highlight,
}: {
	t: number;
	highlight?: number;
}) => {
	const latest = LINES.findLastIndex((line) => t >= appearAt(line.at));
	const focus = highlight ?? latest;
	return (
		<div className="-mx-2.5 flex flex-col">
			{LINES.map((line, i) => {
				const from = appearAt(line.at);
				if (t < from) return null;
				const k = (t - from) / 450;
				const speaker = SPEAKERS[line.who];
				return (
					<div
						key={line.at}
						className="ht-fade-in flex items-baseline gap-3 rounded-[9px] px-2.5 py-[6px] transition-colors duration-300"
						style={{ background: i === focus ? ROSE.wash : "transparent" }}
					>
						<span className="w-7 shrink-0 text-[11px] tabular-nums text-[#9A9A9A]">
							{clock(line.at)}
						</span>
						<span
							className="w-[62px] shrink-0 text-[12.5px] font-medium"
							style={{ color: speaker.color }}
						>
							{speaker.name}
						</span>
						<span className="text-[13.5px] leading-[1.45] text-[#1C1C1C]">
							{typed(line.text, k)}
							<Caret k={k} />
						</span>
					</div>
				);
			})}
		</div>
	);
};

const MeetingPrompt = ({ t }: { t: number }) => {
	const show = seg(t, 200, 600) * (1 - seg(t, 1500, 1800));
	if (show <= 0) return null;
	const press = t > 1300 && t < 1500;
	return (
		<div
			className="absolute z-20 flex items-center gap-3 rounded-[16px] bg-white/95 p-3 shadow-[0_0_0_1px_rgba(17,17,17,0.08),0_18px_40px_-16px_rgba(17,17,17,0.45)] backdrop-blur-md"
			style={{
				left: PROMPT.x,
				top: PROMPT.y,
				width: PROMPT.w,
				opacity: show,
				transform: `translateY(${lerp(-10, 0, show)}px)`,
			}}
		>
			<span className="grid size-[34px] shrink-0 place-items-center rounded-[10px] bg-[#F4F4F5]">
				<CapLogoMark className="size-5" />
			</span>
			<div className="min-w-0 flex-1 leading-tight">
				<div className="text-[13.5px] font-medium text-[#1C1C1C]">
					Meeting detected
				</div>
				<div className="mt-0.5 truncate text-[12px] text-[#8F8F8F]">
					Zoom · {TITLE}
				</div>
			</div>
			<span
				className="flex h-[30px] shrink-0 items-center rounded-full px-3 text-[12.5px] text-white transition-transform duration-150"
				style={{
					background: "#1C1C1C",
					transform: press ? "scale(0.95)" : "none",
				}}
			>
				Take notes
			</span>
		</div>
	);
};

const TranscriptView = ({ t }: { t: number }) => {
	const travel = seg(t, 700, 1300);
	const cursorOut = seg(t, 1700, 2100);
	return (
		<Surface>
			<NotesWindow
				tab="transcript"
				recording={t >= RECORD_AT}
				dock={<RecordDock t={t} />}
			>
				{t < RECORD_AT ? (
					<div className="flex h-full items-center justify-center pb-6 text-[13px] text-[#9A9A9A]">
						The transcript shows here as people speak.
					</div>
				) : (
					<TranscriptRows t={t} />
				)}
			</NotesWindow>
			<MeetingPrompt t={t} />
			<Ripple
				x={TAKE_NOTES.x}
				y={TAKE_NOTES.y}
				k={(t - 1300) / 500}
				color="rgba(244,63,94,0.3)"
			/>
			{cursorOut < 1 ? (
				<Cursor
					x={lerp(700, TAKE_NOTES.x, travel)}
					y={lerp(330, TAKE_NOTES.y, travel)}
					opacity={(t < 500 ? seg(t, 300, 500) : 1) * (1 - cursorOut)}
				/>
			) : null}
		</Surface>
	);
};

type Block =
	| { kind: "heading"; text: string; from: number; to: number }
	| {
			kind: "point" | "task";
			owner?: string;
			text: string;
			at: number;
			from: number;
			to: number;
	  };

const BLOCKS: Block[] = [
	{ kind: "heading", text: "Launch", from: 200, to: 500 },
	{
		kind: "point",
		text: "Launch stays on the 14th, as long as QA signs off on the invoice flow by Monday.",
		at: 9,
		from: 500,
		to: 1700,
	},
	{
		kind: "point",
		text: "QA has two small bugs left.",
		at: 15,
		from: 1700,
		to: 2300,
	},
	{ kind: "heading", text: "Action items", from: 2500, to: 2800 },
	{
		kind: "task",
		owner: "Maya",
		text: "Send the onboarding emails by Friday.",
		at: 26,
		from: 2900,
		to: 3900,
	},
	{
		kind: "task",
		owner: "Leo",
		text: "Update the pricing page once the copy lands.",
		at: 31,
		from: 3900,
		to: 4900,
	},
];

const WRITTEN_AT = 5000;
const LINK_PRESS = 5500;
const LINK_JUMP = 5900;
const LINKED = 4;

const SummaryBlocks = ({ t, pressed }: { t: number; pressed?: number }) => (
	<div className="flex flex-col">
		{BLOCKS.map((block, i) => {
			if (t < block.from) return null;
			const k = (t - block.from) / (block.to - block.from);
			if (block.kind === "heading") {
				return (
					<div
						key={block.text}
						className={classNames(
							"text-[15px] font-semibold tracking-[-0.01em] text-[#1C1C1C]",
							i > 0 && "mt-4",
						)}
					>
						{typed(block.text, k)}
					</div>
				);
			}
			return (
				<div
					key={block.text}
					className="mt-2 flex items-start gap-2.5 text-[13.5px] leading-[1.5] text-[#1C1C1C]"
				>
					{block.kind === "task" ? (
						<span className="mt-[3px] size-[14px] shrink-0 rounded-[4px] shadow-[inset_0_0_0_1.5px_rgba(17,17,17,0.25)]" />
					) : (
						<span className="mt-[9px] size-[5px] shrink-0 rounded-full bg-[#1C1C1C]" />
					)}
					<span>
						{block.owner ? (
							<span className="font-semibold">{block.owner}: </span>
						) : null}
						{typed(block.text, k)}
						<Caret k={k} />
						{k >= 1 ? (
							<Stamp seconds={block.at} active={pressed === i} />
						) : null}
					</span>
				</div>
			);
		})}
	</div>
);

const WritingDock = ({ t }: { t: number }) =>
	t < WRITTEN_AT ? (
		<Pill>
			<span className="ml-2 flex items-center gap-2 pr-2 text-[12.5px] text-[#5F5F5F]">
				<span className="relative flex size-1.5">
					<span className="absolute inline-flex size-full motion-safe:animate-ping rounded-full bg-[#F43F5E] opacity-60" />
					<span className="relative inline-flex size-1.5 rounded-full bg-[#F43F5E]" />
				</span>
				Writing the summary
			</span>
		</Pill>
	) : (
		<Pill>
			<span className="flex h-7 items-center gap-2 rounded-full bg-[#F1F1F3] px-3 text-[12.5px] text-[#1C1C1C]">
				<span className="size-2 rounded-full bg-[#F43F5E]" />
				Record more
			</span>
		</Pill>
	);

const SummaryView = ({ t }: { t: number }) => {
	const jumped = t >= LINK_JUMP;
	const pressed = t >= LINK_PRESS && !jumped ? LINKED : undefined;
	const linked = BLOCKS[LINKED];
	const linkedLine =
		linked && linked.kind !== "heading"
			? LINES.findIndex((line) => line.at === linked.at)
			: -1;
	return (
		<Surface>
			<NotesWindow
				tab={jumped ? "transcript" : "summary"}
				recording={false}
				dock={<WritingDock t={t} />}
			>
				{jumped ? (
					<div className="ht-fade-in">
						<TranscriptRows
							t={Number.POSITIVE_INFINITY}
							highlight={linkedLine}
						/>
					</div>
				) : (
					<SummaryBlocks t={t} pressed={pressed} />
				)}
			</NotesWindow>
		</Surface>
	);
};

const QUESTION = "When are we launching?";
const ANSWER: { text: string; at: number; from: number; to: number }[] = [
	{
		text: "On the 14th, as long as QA signs off on the invoice flow by Monday.",
		at: 9,
		from: 2400,
		to: 3900,
	},
	{
		text: "QA has two small bugs left.",
		at: 15,
		from: 4000,
		to: 4700,
	},
];

const ASKED_AT = 1500;
const THINK_UNTIL = 2400;

const AskDock = ({ t }: { t: number }) => {
	const k = seg(t, 300, 1350);
	const draft = t < ASKED_AT ? typed(QUESTION, k) : "";
	return (
		<div className="flex h-10 w-[480px] items-center gap-2 rounded-full bg-white pl-4 pr-1.5 shadow-[0_0_0_1px_rgba(17,17,17,0.08),0_10px_24px_-14px_rgba(17,17,17,0.35)]">
			<span
				className="min-w-0 flex-1 truncate text-[13px]"
				style={{ color: draft ? INK : "#9A9A9A" }}
			>
				{draft || "Ask about this meeting"}
				{draft ? <Caret k={k} /> : null}
			</span>
			<span
				className="grid size-7 place-items-center rounded-full text-white transition-colors duration-200"
				style={{ background: draft ? "#1C1C1C" : "#D4D4D8" }}
			>
				<ArrowUp className="size-3.5" />
			</span>
		</div>
	);
};

const AskView = ({ t }: { t: number }) => (
	<Surface>
		<NotesWindow tab="summary" recording={false} dock={<AskDock t={t} />}>
			{t >= ASKED_AT ? (
				<div className="flex flex-col gap-4">
					<div className="ht-fade-in self-end rounded-[14px] rounded-br-[6px] bg-[#F1F1F3] px-3.5 py-2 text-[13.5px] text-[#1C1C1C]">
						{QUESTION}
					</div>
					{t < THINK_UNTIL ? (
						<div className="ht-fade-in flex items-center gap-2 text-[12.5px] text-[#8F8F8F]">
							<CapLogoMark className="size-3.5" />
							Thinking…
						</div>
					) : (
						<div className="flex items-start gap-2.5">
							<CapLogoMark className="mt-[3px] size-4 shrink-0" />
							<p className="max-w-[500px] text-[13.5px] leading-[1.6] text-[#1C1C1C]">
								{ANSWER.map((part) => {
									if (t < part.from) return null;
									const k = (t - part.from) / (part.to - part.from);
									return (
										<span key={part.at}>
											{typed(part.text, k)}
											<Caret k={k} />
											{k >= 1 ? <Stamp seconds={part.at} /> : null}{" "}
										</span>
									);
								})}
							</p>
						</div>
					)}
					{t >= 5000 ? (
						<div className="ht-pop-in ml-[26px] flex gap-2">
							<span className="flex h-7 items-center rounded-full bg-white px-3 text-[12.5px] text-[#1C1C1C] shadow-[inset_0_0_0_1px_rgba(17,17,17,0.12)]">
								Draft a follow-up email
							</span>
							<span className="flex h-7 items-center rounded-full bg-white px-3 text-[12.5px] text-[#1C1C1C] shadow-[inset_0_0_0_1px_rgba(17,17,17,0.12)]">
								What did Maya agree to?
							</span>
						</div>
					) : null}
				</div>
			) : null}
		</NotesWindow>
	</Surface>
);

const scene = (
	key: string,
	icon: ReactNode,
	duration: number,
	pose: number,
	View: Scene["View"],
): Scene => {
	const copy = copyOf(NOTES_COPY, key);
	return {
		key,
		label: copy.label,
		icon,
		lead: copy.lead,
		body: copy.body,
		duration,
		pose,
		View,
	};
};

const SCENES: Scene[] = [
	scene("transcript", <AudioLines />, 8000, 7900, TranscriptView),
	scene("summary", <NotebookText />, 7600, 5200, SummaryView),
	scene("ask", <MessageCircleQuestion />, 7400, 7200, AskView),
];

export const NotesStage = () => <Showcase scenes={SCENES} tone={ROSE} />;
