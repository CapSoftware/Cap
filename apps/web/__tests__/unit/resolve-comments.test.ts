// @vitest-environment jsdom

import { act, createElement, Suspense } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
	mergeVisibleComments,
	ResolveComments,
} from "@/app/s/[videoId]/_components/resolve-comments";

describe("mergeVisibleComments", () => {
	it("appends additions, prefers the added copy, and removes deleted ids", () => {
		const initial = [
			{ id: "one", content: "initial one" },
			{ id: "two", content: "initial two" },
		];
		const added = [
			{ id: "two", content: "added two" },
			{ id: "three", content: "added three" },
		];

		expect(mergeVisibleComments(initial, added, ["one"])).toEqual([
			{ id: "two", content: "added two" },
			{ id: "three", content: "added three" },
		]);
	});
});

describe("ResolveComments", () => {
	beforeEach(() => {
		vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	});

	afterEach(() => {
		document.body.replaceChildren();
		vi.unstubAllGlobals();
	});

	it("suspends only its own boundary while a comments promise is pending", async () => {
		let resolveComments: (comments: string[]) => void = () => undefined;
		const comments = new Promise<string[]>((resolve) => {
			resolveComments = resolve;
		});
		const container = document.createElement("div");
		document.body.append(container);
		const root = createRoot(container);

		await act(async () => {
			root.render(
				createElement(
					"div",
					null,
					createElement("video", { "data-player": "" }),
					createElement(
						Suspense,
						{ fallback: createElement("div", null, "comments loading") },
						createElement(ResolveComments<string[]>, {
							comments,
							render: (resolved) =>
								createElement("div", null, resolved.join(",")),
						}),
					),
				),
			);
		});

		expect(container.querySelector("[data-player]")).not.toBeNull();
		expect(container.textContent).toContain("comments loading");
		expect(container.textContent).not.toContain("first");

		await act(async () => {
			resolveComments(["first"]);
			await comments;
		});

		expect(container.textContent).toContain("first");
		expect(container.textContent).not.toContain("comments loading");

		await act(async () => root.unmount());
	});
});
