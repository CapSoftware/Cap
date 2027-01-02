// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { Stepper } from "@/app/(org)/dashboard/settings/organization/components/CustomDomainDialog/Stepper";
import { StepStatus } from "@/app/(org)/dashboard/settings/organization/components/CustomDomainDialog/types";

let root: Root;
let host: HTMLDivElement;

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	host = document.createElement("div");
	document.body.append(host);
	root = createRoot(host);
});

afterEach(() => {
	act(() => root.unmount());
	host.remove();
	vi.unstubAllGlobals();
});

const step = (name: string) =>
	Array.from(host.querySelectorAll("button")).find((button) =>
		button.textContent?.includes(name),
	);

it("lets the keyboard reach completed steps and nothing else", () => {
	const onStepClick = vi.fn();
	act(() =>
		root.render(
			<Stepper
				onStepClick={onStepClick}
				steps={[
					{ id: "domain", name: "Domain", status: StepStatus.COMPLETED },
					{ id: "verify", name: "Verify", status: StepStatus.CURRENT },
					{ id: "success", name: "Success", status: StepStatus.PENDING },
				]}
			/>,
		),
	);

	const completed = step("Domain");
	completed?.focus();
	expect(completed).toBeDefined();
	expect(document.activeElement).toBe(completed);
	expect(step("Verify")?.disabled).toBe(true);
	expect(step("Success")?.disabled).toBe(true);

	act(() => completed?.click());
	expect(onStepClick).toHaveBeenCalledExactlyOnceWith(0);
});
