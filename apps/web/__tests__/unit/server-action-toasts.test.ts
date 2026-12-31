import { readFileSync } from "node:fs";
import ts from "typescript";
import { describe, expect, it } from "vitest";

function exposesErrorMessage(node: ts.Node): boolean {
	if (ts.isConditionalExpression(node)) {
		return (
			exposesErrorMessage(node.whenTrue) || exposesErrorMessage(node.whenFalse)
		);
	}
	if (
		ts.isPropertyAccessExpression(node) &&
		node.name.text === "message" &&
		ts.isIdentifier(node.expression) &&
		["error", "err", "e", "cause"].includes(node.expression.text)
	) {
		return true;
	}
	return ts.forEachChild(node, exposesErrorMessage) ?? false;
}

function rawErrorToasts(path: string, source: string) {
	const file = ts.createSourceFile(path, source, ts.ScriptTarget.Latest);
	const violations: string[] = [];
	function visit(node: ts.Node) {
		if (
			ts.isCallExpression(node) &&
			["toast.error", "toast.promise"].includes(
				node.expression.getText(file),
			) &&
			node.arguments.some(exposesErrorMessage)
		) {
			const { line } = file.getLineAndCharacterOfPosition(node.getStart(file));
			violations.push(`${path}:${line + 1}`);
		}
		ts.forEachChild(node, visit);
	}
	visit(file);
	return violations;
}

describe("server action error toasts", () => {
	it("flags direct, conditional and interpolated exceptions but allows action results and fallbacks", () => {
		const source = [
			"toast.error(error.message)",
			'toast.error(err instanceof Error ? err.message : "Failed")',
			`toast.error(\`Failed: \${e.message}\`)`,
			"toast.promise(request, { error: (cause) => cause.message })",
			"toast.error(result.message)",
			'toast.error(getClientErrorMessage(error, "Failed"))',
		].join(";\n");
		expect(rawErrorToasts("ui.tsx", source)).toEqual([
			"ui.tsx:1",
			"ui.tsx:2",
			"ui.tsx:3",
			"ui.tsx:4",
		]);
	});

	it("uses a fallback for thrown errors in components that import server actions", () => {
		const files = ts.sys.readDirectory(
			".",
			[".tsx", ".ts"],
			["node_modules", ".next", "__tests__"],
		);
		const violations = files.flatMap((path) => {
			const source = readFileSync(path, "utf8");
			if (!source.includes("@/actions/") || !source.includes("toast"))
				return [];
			return rawErrorToasts(path, source);
		});
		expect(violations).toEqual([]);
	});
});
