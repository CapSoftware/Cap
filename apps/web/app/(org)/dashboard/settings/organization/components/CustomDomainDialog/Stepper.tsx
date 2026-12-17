import clsx from "clsx";
import { Check } from "lucide-react";
import { Fragment } from "react";
import { Icon } from "@/components/app-ui/icon";
import { StepStatus } from "./types";

interface StepperProps {
	steps: Array<{
		id: string;
		name: string;
		status: StepStatus;
		hasError?: boolean;
	}>;
	onStepClick?: (index: number) => void;
}

export const Stepper = ({ steps, onStepClick }: StepperProps) => (
	<div className="flex items-center px-5 pt-5 w-full">
		{steps.map((step, index) => {
			const completed = step.status === StepStatus.COMPLETED;
			const current = step.status === StepStatus.CURRENT;
			const last = index === steps.length - 1;
			const content = (
				<>
					<span
						aria-hidden="true"
						className={clsx(
							"flex justify-center items-center rounded-full border size-5 shrink-0 font-medium tabular-nums text-micro transition-colors duration-200",
							step.hasError
								? "border-transparent bg-app-danger text-white"
								: completed || current
									? "border-transparent bg-app-accent-fill text-white"
									: "bg-transparent border-app-line-strong text-fg-3",
						)}
					>
						{step.hasError ? (
							"!"
						) : completed || (current && last) ? (
							<Icon icon={Check} size={12} />
						) : (
							index + 1
						)}
					</span>
					<span
						className={clsx(
							"whitespace-nowrap text-ui",
							step.hasError
								? "text-app-danger-text"
								: completed || current
									? "text-fg-1"
									: "text-fg-3",
						)}
					>
						{step.name}
					</span>
				</>
			);
			return (
				<Fragment key={step.id}>
					{completed && onStepClick ? (
						<button
							type="button"
							className="flex gap-1.5 items-center rounded-md hit focus-ring hover:opacity-80 sm:gap-2"
							onClick={() => onStepClick(index)}
						>
							{content}
						</button>
					) : (
						<span
							aria-current={current ? "step" : undefined}
							className="flex gap-1.5 items-center sm:gap-2"
						>
							{content}
						</span>
					)}
					{!last && (
						<span className="flex-1 mx-1.5 h-px bg-app-line sm:mx-3">
							<span
								className={clsx(
									"block h-full origin-left bg-app-accent-fill motion-safe:transition-transform",
									completed ? "scale-x-100" : "scale-x-0",
								)}
							/>
						</span>
					)}
				</Fragment>
			);
		})}
	</div>
);
