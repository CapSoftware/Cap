import { JSDOM } from "jsdom";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it, vi } from "vitest";
import Loading from "@/app/(org)/dashboard/settings/account/loading";
import OnboardingLayout from "@/app/(org)/onboarding/layout";

vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => ({ onboardingSteps: {} }),
}));
vi.mock("next/navigation", () => ({
	usePathname: () => "/onboarding/welcome",
}));
vi.mock("@/app/(org)/onboarding/components/Bottom", () => ({
	default: () => null,
}));

it("keeps the signed-in account sections in place during loading", () => {
	const { document } = new JSDOM(renderToStaticMarkup(<Loading />)).window;
	expect(
		Array.from(
			document.querySelectorAll("h2"),
			(heading) => heading.textContent,
		),
	).toEqual(["Profile", "Passkeys", "Cap CLI access", "Sessions"]);
});

it("leaves the main landmark to the root layout on onboarding pages", async () => {
	const content = await OnboardingLayout({ children: <h1>Welcome</h1> });
	const { document } = new JSDOM(renderToStaticMarkup(<main>{content}</main>))
		.window;
	expect(document.querySelectorAll('main, [role="main"]')).toHaveLength(1);
	expect(document.querySelector("main h1")?.textContent).toBe("Welcome");
	expect(
		document.querySelector('[aria-current="step"]')?.textContent,
	).toContain("Welcome");
});
