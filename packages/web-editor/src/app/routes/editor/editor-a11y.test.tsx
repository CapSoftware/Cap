// @vitest-environment jsdom

import { ToggleButton as KToggleButton } from "@kobalte/core/toggle-button";
import { fireEvent, within } from "@testing-library/dom";
import type { JSX } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, describe, expect, it, vi } from "vitest";
import { CameraPositionGrid } from "./camera-position-grid";
import { EditorButton } from "./ui";

const disposers: Array<() => void> = [];

function mount(view: () => JSX.Element) {
	const container = document.createElement("div");
	document.body.append(container);
	disposers.push(render(view, container));
	return within(container);
}

afterEach(() => {
	for (const dispose of disposers.splice(0)) dispose();
	document.body.replaceChildren();
});

describe("editor controls have accessible names", () => {
	it("names the icon-only split toggle after its tooltip", () => {
		const screen = mount(() => (
			<EditorButton<typeof KToggleButton>
				as={KToggleButton}
				tooltipText="Toggle Split"
				pressed={false}
				variant="danger"
				leftIcon={<svg aria-hidden="true" />}
			/>
		));
		const split = screen.getByRole("button", { name: "Toggle Split" });
		expect(split.getAttribute("aria-pressed")).toBe("false");
	});

	it("keeps a name the caller gives an icon-only button", () => {
		const screen = mount(() => (
			<EditorButton
				tooltipText="Zoom out"
				aria-label="Zoom the timeline out"
				leftIcon={<svg aria-hidden="true" />}
			/>
		));
		expect(
			screen.getByRole("button", { name: "Zoom the timeline out" }),
		).toBeTruthy();
	});

	it("leaves a button with a visible label named by that label", () => {
		const screen = mount(() => (
			<EditorButton tooltipText="Restore the default position">
				Reset
			</EditorButton>
		));
		const reset = screen.getByRole("button", { name: "Reset" });
		expect(reset.hasAttribute("aria-label")).toBe(false);
	});

	it("labels the camera position group and each of its cells", () => {
		const onChange = vi.fn<(value: string) => void>();
		const screen = mount(() => (
			<CameraPositionGrid value="right:bottom" onChange={onChange} />
		));
		const group = screen.getByRole("radiogroup", { name: "Camera position" });
		const cells = within(group).getAllByRole("radio");
		expect(cells).toHaveLength(6);
		expect(
			[
				"Top left",
				"Top center",
				"Top right",
				"Bottom left",
				"Bottom center",
				"Bottom right",
			].map((name) => within(group).getByRole("radio", { name })),
		).toEqual(cells);
		expect(
			(
				within(group).getByRole("radio", {
					name: "Bottom right",
				}) as HTMLInputElement
			).checked,
		).toBe(true);
		fireEvent.click(within(group).getByRole("radio", { name: "Bottom left" }));
		expect(onChange).toHaveBeenCalledWith("left:bottom");
	});
});
