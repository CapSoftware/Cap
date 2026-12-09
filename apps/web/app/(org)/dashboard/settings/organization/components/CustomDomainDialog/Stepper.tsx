import clsx from "clsx";
import { Check } from "lucide-react";
import { motion } from "motion/react";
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

export const Stepper = ({ steps, onStepClick }: StepperProps) => {
	return (
		<div className="flex items-center px-5 pt-5 w-full">
			{steps.map((step, index) => (
				<Fragment key={step.id}>
					<div
						className={clsx(
							"flex gap-2 items-center",
							onStepClick &&
								step.status === StepStatus.COMPLETED &&
								"cursor-pointer hover:opacity-80 transition-opacity",
						)}
						onClick={() =>
							onStepClick &&
							step.status === StepStatus.COMPLETED &&
							onStepClick(index)
						}
					>
						<div
							className={clsx(
								"flex justify-center items-center rounded-full border size-5 shrink-0 transition-colors duration-200",
								step.hasError
									? "border-transparent bg-app-danger"
									: step.status !== StepStatus.PENDING
										? "border-transparent bg-app-accent-fill"
										: "bg-transparent border-app-line-strong",
							)}
						>
							{step.hasError ? (
								<span className="font-medium text-white text-micro">!</span>
							) : step.status === StepStatus.COMPLETED ? (
								<Icon icon={Check} size={12} className="text-white" />
							) : (
								<p
									className={clsx(
										"font-medium text-micro tabular-nums",
										step.status !== StepStatus.PENDING
											? "text-white"
											: "text-fg-3",
									)}
								>
									{index + 1}
								</p>
							)}
						</div>
						<p
							className={clsx(
								"whitespace-nowrap transition-colors duration-200 text-ui",
								step.hasError
									? "text-app-danger-text"
									: step.status !== StepStatus.PENDING
										? "text-fg-1"
										: "text-fg-3",
							)}
						>
							{step.name}
						</p>
					</div>
					{index !== steps.length - 1 && (
						<div className="overflow-hidden relative flex-1 mx-3 h-px bg-app-line">
							<motion.div
								initial={{
									width: step.status === StepStatus.COMPLETED ? "100%" : 0,
								}}
								animate={{
									width: step.status === StepStatus.COMPLETED ? "100%" : 0,
								}}
								transition={{ duration: 0.3 }}
								className="absolute inset-y-0 left-0 bg-app-accent-fill"
							/>
						</div>
					)}
				</Fragment>
			))}
		</div>
	);
};
