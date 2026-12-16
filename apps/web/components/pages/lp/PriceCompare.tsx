"use client";

import { classNames } from "@cap/utils/helpers";
import { Minus, Plus } from "lucide-react";
import { useId, useState } from "react";
import { CAP_PRO, LOOM_BUSINESS } from "./content";

type Billing = "annual" | "monthly";

const MIN_SEATS = 1;
const MAX_SEATS = 1000;

const clampSeats = (value: number) =>
	Math.min(MAX_SEATS, Math.max(MIN_SEATS, Math.round(value)));

const money = (amount: number) =>
	amount.toLocaleString("en-US", {
		style: "currency",
		currency: "USD",
		minimumFractionDigits: Number.isInteger(amount) ? 0 : 2,
		maximumFractionDigits: 2,
	});

const STEP_BUTTON =
	"grid size-9 place-items-center rounded-[10px] text-[#111111] transition-colors duration-200 hover:bg-[#EDF1F6] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#55A0EA] disabled:opacity-40 disabled:hover:bg-transparent";

const PriceRow = ({
	name,
	perSeat,
	total,
	highlight,
}: {
	name: string;
	perSeat: string;
	total: string;
	highlight?: boolean;
}) => (
	<div
		className={classNames(
			"flex items-center justify-between gap-4 rounded-[14px] px-4 py-3.5",
			highlight
				? "bg-[#E4F0FB] shadow-[inset_0_0_0_1px_rgba(63,127,205,0.25)]"
				: "bg-[#F8FAFC] shadow-[inset_0_0_0_1px_rgba(17,17,17,0.05)]",
		)}
	>
		<div className="min-w-0">
			<p className="text-[15px] font-medium leading-[1.3] text-[#111111]">
				{name}
			</p>
			<p className="mt-0.5 text-[13px] text-[rgba(17,17,17,0.6)]">{perSeat}</p>
		</div>
		<p className="shrink-0 text-[22px] font-normal tracking-[-0.02em] text-[#111111] tabular-nums">
			{total}
		</p>
	</div>
);

export const PriceCompare = ({
	anchor,
	compareLoom = true,
	className,
}: {
	anchor?: string;
	compareLoom?: boolean;
	className?: string;
}) => {
	const seatsId = useId();
	const [billing, setBilling] = useState<Billing>("annual");
	const [seats, setSeats] = useState(10);
	const [draft, setDraft] = useState("10");
	const annual = billing === "annual";

	const updateSeats = (value: number) => {
		const next = clampSeats(value);
		setSeats(next);
		setDraft(String(next));
	};

	const cadence = annual ? "a year" : "a month";
	const capSeat = annual ? CAP_PRO.yearlyTotal : CAP_PRO.monthly;
	const loomSeat = annual ? LOOM_BUSINESS.yearlyTotal : LOOM_BUSINESS.monthly;
	const saving = (loomSeat - capSeat) * seats;

	return (
		<div
			id={anchor}
			className={classNames(
				"scroll-mt-28 rounded-[22px] bg-white p-5 shadow-[0_0_0_1px_rgba(17,17,17,0.06),0_30px_60px_-40px_rgba(17,24,39,0.3)] sm:p-6",
				className,
			)}
		>
			<div className="flex flex-wrap items-center justify-between gap-3">
				<p className="text-[17px] font-medium tracking-[-0.02em] text-[#111111]">
					What your team would pay
				</p>
				<div className="flex items-center gap-0.5 rounded-full bg-[#EEF1F5] p-1 shadow-[inset_0_0_0_1px_rgba(17,17,17,0.04)]">
					{(["annual", "monthly"] as const).map((option) => {
						const active = billing === option;
						return (
							<button
								key={option}
								type="button"
								onClick={() => setBilling(option)}
								aria-pressed={active}
								className={classNames(
									"h-7 rounded-full px-3.5 text-[13px] font-medium transition-colors duration-200 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#111111]",
									active
										? "bg-white text-[#111111] shadow-[0_1px_2px_rgba(17,17,17,0.08),0_0_0_1px_rgba(17,17,17,0.06)]"
										: "text-[rgba(17,17,17,0.64)] hover:text-[#111111]",
								)}
							>
								{option === "annual" ? "Yearly" : "Monthly"}
							</button>
						);
					})}
				</div>
			</div>

			<div className="mt-5 flex items-center justify-between gap-4 border-y border-[#E1E7EE] py-3">
				<label
					htmlFor={seatsId}
					className="text-[15px] text-[rgba(17,17,17,0.72)]"
				>
					People who record
				</label>
				<div className="flex items-center gap-1">
					<button
						type="button"
						aria-label="Remove a seat"
						onClick={() => updateSeats(seats - 1)}
						disabled={seats <= MIN_SEATS}
						className={STEP_BUTTON}
					>
						<Minus className="size-4" />
					</button>
					<input
						id={seatsId}
						type="number"
						inputMode="numeric"
						min={MIN_SEATS}
						max={MAX_SEATS}
						value={draft}
						onChange={(event) => {
							setDraft(event.target.value);
							const parsed = Number.parseInt(event.target.value, 10);
							if (Number.isFinite(parsed)) setSeats(clampSeats(parsed));
						}}
						onBlur={() => setDraft(String(seats))}
						className="h-9 w-16 rounded-[10px] border border-[#D3DCE6] bg-white text-center text-[15px] text-[#111111] tabular-nums [appearance:textfield] focus:outline-none focus-visible:ring-2 focus-visible:ring-[#55A0EA] [&::-webkit-inner-spin-button]:appearance-none [&::-webkit-outer-spin-button]:appearance-none"
					/>
					<button
						type="button"
						aria-label="Add a seat"
						onClick={() => updateSeats(seats + 1)}
						disabled={seats >= MAX_SEATS}
						className={STEP_BUTTON}
					>
						<Plus className="size-4" />
					</button>
				</div>
			</div>

			<div className="mt-4 space-y-2" aria-live="polite">
				<PriceRow
					name="Cap Pro"
					perSeat={
						annual
							? `${money(CAP_PRO.annualPerMonth)} per user a month, billed yearly`
							: `${money(CAP_PRO.monthly)} per user a month`
					}
					total={money(capSeat * seats)}
					highlight
				/>
				{compareLoom ? (
					<PriceRow
						name="Loom Business"
						perSeat={
							annual
								? `${money(LOOM_BUSINESS.yearlyTotal / 12)} per user a month, billed yearly`
								: `${money(LOOM_BUSINESS.monthly)} per user a month`
						}
						total={money(loomSeat * seats)}
					/>
				) : null}
			</div>

			<p className="mt-4 text-[14px] leading-[1.5] text-[rgba(17,17,17,0.64)]">
				{compareLoom ? (
					<>
						<span className="font-medium text-[#111111]">
							{money(saving)} less {cadence}
						</span>{" "}
						on Cap Pro.{" "}
					</>
				) : (
					<>
						<span className="font-medium text-[#111111]">
							{money(capSeat * seats)} {cadence}
						</span>{" "}
						for {seats} {seats === 1 ? "person" : "people"}.{" "}
					</>
				)}
				Teammates who only watch join for free.
			</p>
		</div>
	);
};
