import { execFileSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { resolveMacosDeploymentTarget } from "./build-macos-packages.mjs";

const ALLOWED_SCREENCAPTUREKIT_STRONG_SYMBOLS = new Set([
	"_SCStreamErrorDomain",
	"_SCStreamFrameInfoDisplayTime",
	"_SCStreamFrameInfoStatus",
]);

function parseVersion(version) {
	const parts = version.split(".").map(Number);
	return [parts[0] ?? 0, parts[1] ?? 0, parts[2] ?? 0];
}

function compareVersions(a, b) {
	const left = parseVersion(a);
	const right = parseVersion(b);
	for (let index = 0; index < 3; index++) {
		if (left[index] !== right[index]) return left[index] - right[index];
	}
	return 0;
}

export function checkMacosMinVersion(otoolOutput, maxDeploymentTarget) {
	const match = /^\s*minos\s+(\d+(?:\.\d+){0,2})\s*$/m.exec(otoolOutput);
	if (!match) {
		throw new Error("Could not find LC_BUILD_VERSION minos in otool -l output");
	}
	const minos = match[1];
	if (compareVersions(minos, maxDeploymentTarget) > 0) {
		throw new Error(
			`Mach-O minos ${minos} exceeds MACOSX_DEPLOYMENT_TARGET ${maxDeploymentTarget}`,
		);
	}
	return minos;
}

export function checkMacosImports(dyldOutput) {
	const forbidden = [];
	let matchedImports = 0;
	const linePattern =
		/^\s*(?:0x[0-9a-fA-F]+\s+)?(\S+)\s+(\[weak-import\]\s+)?\(from\s+([^)]+)\)\s*$/;
	for (const line of dyldOutput.split(/\r?\n/)) {
		const match = linePattern.exec(line);
		if (!match) continue;
		matchedImports += 1;
		const [, symbol, weakFlag, library] = match;
		if (weakFlag) continue;
		if (library === "VisionKit") {
			forbidden.push(`${symbol} (from ${library})`);
			continue;
		}
		if (
			library === "ScreenCaptureKit" &&
			!ALLOWED_SCREENCAPTUREKIT_STRONG_SYMBOLS.has(symbol)
		) {
			forbidden.push(`${symbol} (from ${library})`);
		}
	}
	if (matchedImports === 0) {
		throw new Error("Could not parse any Mach-O imports from dyld_info output");
	}
	if (forbidden.length > 0) {
		throw new Error(
			`Found non-weak macOS symbols that break launch on older supported macOS versions:\n${forbidden.map((entry) => `  - ${entry}`).join("\n")}`,
		);
	}
}

export function verifyMacosBinary(
	binaryPath,
	{
		maxDeploymentTarget = resolveMacosDeploymentTarget(
			process.env.MACOSX_DEPLOYMENT_TARGET,
		),
		execFile = execFileSync,
	} = {},
) {
	const otoolOutput = execFile("otool", ["-l", binaryPath], {
		encoding: "utf8",
	});
	const minos = checkMacosMinVersion(otoolOutput, maxDeploymentTarget);
	const dyldOutput = execFile("dyld_info", ["-imports", binaryPath], {
		encoding: "utf8",
		maxBuffer: 16 * 1024 * 1024,
	});
	checkMacosImports(dyldOutput);
	return { minos };
}

if (
	process.argv[1] &&
	path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)
) {
	const filePath = process.argv[2];
	if (!filePath) {
		throw new Error("Usage: node scripts/verify-macos-imports.mjs <binary>");
	}
	const { minos } = verifyMacosBinary(filePath);
	console.log(`Verified macOS binary imports (minos ${minos}): ${filePath}`);
}
