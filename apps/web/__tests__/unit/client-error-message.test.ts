import { describe, expect, it } from "vitest";
import { getClientErrorMessage } from "@/lib/client-error-message";

describe("getClientErrorMessage", () => {
	const fallback = "Could not save your settings.";

	it.each([
		new Error("Minified React error #441; visit https://react.dev/errors/441"),
		new Error(
			"Error: Minified React error #418; visit https://react.dev/errors/418",
		),
		new Error(
			"An error occurred in the Server Components render. The specific message is omitted in production builds to avoid leaking sensitive details.",
		),
		Object.assign(new Error("Internal details"), { digest: "123456" }),
		new Error("   "),
		{ message: "Internal details" },
		null,
	])("uses the fallback for %s", (error) => {
		expect(getClientErrorMessage(error, fallback)).toBe(fallback);
	});

	it("keeps client validation messages", () => {
		const message = "Please select a PNG or JPEG image";
		expect(getClientErrorMessage(new Error(message), fallback)).toBe(message);
	});
});
