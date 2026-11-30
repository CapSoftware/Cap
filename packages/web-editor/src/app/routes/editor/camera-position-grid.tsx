import { RadioGroup } from "@kobalte/core/radio-group";
import { cx } from "cva";
import { For } from "solid-js";

const CELLS = [
	{ x: "left", y: "top", label: "Top left" },
	{ x: "center", y: "top", label: "Top center" },
	{ x: "right", y: "top", label: "Top right" },
	{ x: "left", y: "bottom", label: "Bottom left" },
	{ x: "center", y: "bottom", label: "Bottom center" },
	{ x: "right", y: "bottom", label: "Bottom right" },
] as const;

/// Values are `x:y`, such as `left:bottom`; anything else selects no cell.
export function CameraPositionGrid(props: {
	value: string;
	onChange: (value: string) => void;
}) {
	return (
		<RadioGroup
			value={props.value}
			onChange={props.onChange}
			aria-label="Camera position"
			class="mt-1 rounded-xl bg-ed-card-2 w-full h-30 relative"
		>
			<For each={CELLS}>
				{(item) => {
					const itemValue = `${item.x}:${item.y}`;
					const selected = () => props.value === itemValue;
					return (
						<RadioGroup.Item value={itemValue}>
							<RadioGroup.ItemInput class="peer" />
							<RadioGroup.ItemLabel class="sr-only">
								{item.label}
							</RadioGroup.ItemLabel>
							<RadioGroup.ItemControl
								class={cx(
									"size-6 shrink-0 rounded-md absolute flex justify-center items-center focus-visible:outline-solid focus-visible:outline-2 focus-visible:outline-blue-9 focus-visible:outline-offset-2 peer-focus-visible:outline-solid peer-focus-visible:outline-2 peer-focus-visible:outline-blue-9 peer-focus-visible:outline-offset-2 transition-colors duration-100",
									selected() ? "bg-ed-accent" : "bg-ed-ctl-active",
									item.x === "left"
										? "left-2"
										: item.x === "right"
											? "right-2"
											: "left-1/2 transform -translate-x-1/2",
									item.y === "top" ? "top-2" : "bottom-2",
								)}
							>
								<div class="size-2 shrink-0 bg-solid-white rounded-full" />
							</RadioGroup.ItemControl>
						</RadioGroup.Item>
					);
				}}
			</For>
		</RadioGroup>
	);
}
