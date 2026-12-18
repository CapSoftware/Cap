import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { buildMacosPackages } from "./build-macos-packages.mjs";

const repoRoot = path.resolve(
	path.dirname(fileURLToPath(import.meta.url)),
	"..",
);
export const gpuiDirectory = path.join(repoRoot, "apps", "desktop-gpui");
export const gpuiToolchain = process.env.CAP_GPUI_RUST_TOOLCHAIN || "1.95.0";

const platformConfigNames = {
	darwin: "tauri.macos.conf.json",
	win32: "tauri.windows.conf.json",
	linux: "tauri.linux.conf.json",
};

export function targetPlatform(target) {
	if (/-apple-darwin$/.test(target)) return "darwin";
	if (/-pc-windows-msvc$/.test(target)) return "win32";
	if (/-unknown-linux-gnu$/.test(target)) return "linux";
	return null;
}

export function mainBinaryName(target) {
	return targetPlatform(target) === "win32" ? "Cap.exe" : "Cap";
}

export function gpuiBinaryPath(target, profile = "release") {
	const extension = targetPlatform(target) === "win32" ? ".exe" : "";
	return path.join(
		gpuiDirectory,
		"target",
		target,
		profile,
		`cap-gpui${extension}`,
	);
}

const sharedLicenses = {
	"../../packaging/licenses/onnxruntime/LICENSE.txt":
		"licenses/onnxruntime/LICENSE.txt",
	"../../packaging/licenses/whisper.cpp/LICENSE.txt":
		"licenses/whisper.cpp/LICENSE.txt",
};

export function gpuiPlatformConfig(platform) {
	if (platform === "darwin") {
		return {
			bundle: {
				resources: {
					"../../target/native-deps/onnxruntime/lib/libonnxruntime.dylib":
						"onnxruntime/lib/libonnxruntime.dylib",
					"../../packaging/licenses/macos/NOTICE.txt": "licenses/NOTICE.txt",
					"src/text_capture/PaddleOCR-NOTICE.txt":
						"licenses/paddleocr/NOTICE.txt",
					...sharedLicenses,
				},
			},
		};
	}
	if (platform === "win32") {
		return {
			bundle: {
				resources: {
					"../../target/ffmpeg/bin/*.dll": "./",
					"../../target/ffmpeg/LICENSE": "licenses/ffmpeg/LICENSE.txt",
					"../../target/ffmpeg/README.txt": "licenses/ffmpeg/README.txt",
					"../../target/native-deps/dxc/*.dll": "./",
					"../../target/native-deps/dxc/LICENSE-*.txt": "licenses/dxc/",
					"../../target/native-deps/onnxruntime/lib/*.dll": "./",
					"../../target/native-deps/onnxruntime/lib/ThirdPartyNotices.txt":
						"licenses/onnxruntime/ThirdPartyNotices.txt",
					"../../target/native-deps/vcruntime/*.dll": "./",
					"../../packaging/licenses/windows/NOTICE.txt": "licenses/NOTICE.txt",
					...sharedLicenses,
				},
			},
		};
	}
	return null;
}

export function bundleArguments(target, args) {
	return ["tauri", "bundle", "--target", target, ...args];
}

export function bundleEnvironment(env) {
	return {
		...env,
		TAURI_APP_PATH: gpuiDirectory,
		RUSTUP_TOOLCHAIN: gpuiToolchain,
	};
}

function validate(target, args) {
	const platform = targetPlatform(target ?? "");
	if (!platform || platform !== process.platform) {
		throw new Error(
			"Run on the target platform: node scripts/bundle-gpui.mjs <target-triple> [--skip-build] [--no-bundle] [tauri bundle options]",
		);
	}
	if (args.some((argument) => /^--(?:target|debug)(?:=|$)/.test(argument))) {
		throw new Error("The GPUI bundle is always a release build for <target>");
	}
	return platform;
}

function run(command, args, options = {}) {
	const result = spawnSync(command, args, { stdio: "inherit", ...options });
	if (result.error) throw result.error;
	if (result.status !== 0) {
		throw new Error(
			`${command} ${args.join(" ")} failed with ${result.signal ?? result.status}`,
		);
	}
}

const sha256 = (contents) =>
	createHash("sha256").update(contents).digest("hex");

const windowsFfmpegFiles = {
	"bin/avcodec-61.dll":
		"d84c1d56ac085607225bca6dea174ca7a23ce202b65318605e3d151af0466355",
	"bin/avdevice-61.dll":
		"910bdd0998abe27d42e7e30ea6b39cc99af9fba742a2e560dda3597551ce5a11",
	"bin/avfilter-10.dll":
		"319fe785c5467aa67fc2e0da6d2d78f9fb370b5bd56ffa62567a902532e5ab35",
	"bin/avformat-61.dll":
		"db5636a41cf9d125a993359a6f0d963733bd4743bb333ea203d911e9f199eaa0",
	"bin/avutil-59.dll":
		"a6a71f986c0acf40bee8cc1f17b3d5cd300f65ed6c6a9c37a72eb0788ea6a602",
	"bin/postproc-58.dll":
		"903b9c2f3e35ae8e5e9e0d21146e9f00e021e65d7e2cf825aae16cc3265cdebc",
	"bin/swresample-5.dll":
		"2501936f861d6bdc874a6e5ba8d903b07d186d2f33a7a8d5866e7308ad14b940",
	"bin/swscale-8.dll":
		"a745cf080f10b743f08b1bbcce2d4459708cbcb9045de7fcd82e4ec190dd9d78",
	LICENSE: "8ceb4b9ee5adedde47b31e975c1d90c73ad27b6b165a1dcd80c7c545eb65b903",
	"README.txt":
		"f07324dcfdc1d93369fbfa14e54b63f367f5dff6d69f1bade8785873678fadd1",
};

export async function verifyWindowsFfmpeg(directory) {
	for (const name of await fs.readdir(path.join(directory, "bin"))) {
		if (
			/\.dll$/i.test(name) &&
			!Object.hasOwn(windowsFfmpegFiles, `bin/${name}`)
		) {
			throw new Error(`Unexpected FFmpeg DLL: ${name}`);
		}
	}
	for (const [name, expected] of Object.entries(windowsFfmpegFiles)) {
		const file = path.join(directory, name);
		if (
			!(await fs.lstat(file)).isFile() ||
			sha256(await fs.readFile(file)) !== expected
		) {
			throw new Error(
				`FFmpeg SHA-256 mismatch for ${file}. Move target/ffmpeg aside and rerun cap-setup.`,
			);
		}
	}
}

export async function stageMainBinary(target) {
	const source = gpuiBinaryPath(target);
	const destination = path.join(path.dirname(source), mainBinaryName(target));
	const built = await fs.readFile(source);
	if (built.length === 0) throw new Error(`${source} is empty`);
	await fs.copyFile(source, destination);
	await fs.chmod(destination, (await fs.stat(source)).mode & 0o7777);
	if (sha256(await fs.readFile(destination)) !== sha256(built)) {
		throw new Error(`${destination} does not match ${source}`);
	}
	return destination;
}

// Protected recording captures the screen in helper processes. They run the
// app binary from their own bundle inside Cap.app: ScreenCaptureKit treats
// the processes of one bundle as one client, and a helper sharing Cap.app's
// bundle never gets a frame while the app connects at recording start.
export const captureHelperBundle = "Cap Capture Helper.app";
// Built by the same cargo build as the app: only the capture path.
export const captureHelperBinary = "cap-capture-helper";
const captureHelperDestination = `Helpers/${captureHelperBundle}`;
const appFrameworks = "@executable_path/../Frameworks/";
const helperFrameworks = "@executable_path/../../../../Frameworks/";

export function captureHelperInfoPlist(version) {
	const versionKeys = version
		? `\t<key>CFBundleShortVersionString</key>\n\t<string>${version}</string>\n\t<key>CFBundleVersion</key>\n\t<string>${version}</string>\n`
		: "";
	return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
\t<key>CFBundleExecutable</key>
\t<string>${captureHelperBinary}</string>
\t<key>CFBundleIdentifier</key>
\t<string>so.cap.desktop.capture-helper</string>
\t<key>CFBundleName</key>
\t<string>Cap Capture Helper</string>
\t<key>CFBundlePackageType</key>
\t<string>APPL</string>
${versionKeys}\t<key>LSBackgroundOnly</key>
\t<true/>
\t<key>LSMinimumSystemVersion</key>
\t<string>12.3</string>
</dict>
</plist>
`;
}

// Load commands of the app binary that point at Cap.app's Frameworks, as
// seen from the helper bundle four levels down.
export function captureHelperLibraryChanges(otoolOutput) {
	return otoolOutput
		.split("\n")
		.map((line) => line.trim().split(" (compatibility")[0])
		.filter((library) => library.startsWith(appFrameworks))
		.map((library) => [
			library,
			helperFrameworks + library.slice(appFrameworks.length),
		]);
}

export function captureHelperFiles(helper) {
	return {
		[captureHelperDestination]: path.relative(gpuiDirectory, helper),
	};
}

// Builds `Cap Capture Helper.app` next to the staged main binary and signs
// it, so the app bundle signs over code that is already signed.
export async function stageCaptureHelper(
	target,
	mainBinary,
	env = process.env,
) {
	const built = path.join(
		path.dirname(gpuiBinaryPath(target)),
		captureHelperBinary,
	);
	const helper = path.join(
		path.dirname(mainBinary),
		"capture-helper",
		captureHelperBundle,
	);
	await fs.rm(helper, { recursive: true, force: true });
	await fs.mkdir(path.join(helper, "Contents", "MacOS"), { recursive: true });
	const executable = path.join(
		helper,
		"Contents",
		"MacOS",
		captureHelperBinary,
	);
	await fs.copyFile(built, executable).catch(() => {
		throw new Error(
			`${built} is missing; build the GPUI crate's ${captureHelperBinary} bin`,
		);
	});
	await fs.chmod(executable, (await fs.stat(built)).mode & 0o7777);
	const libraries = spawnSync("otool", ["-L", executable], {
		encoding: "utf8",
	});
	if (libraries.status !== 0) throw new Error(`otool -L ${executable} failed`);
	for (const [from, to] of captureHelperLibraryChanges(libraries.stdout)) {
		run("install_name_tool", ["-change", from, to, executable], {
			stdio: ["ignore", "inherit", "ignore"],
		});
	}
	const cargo = await fs.readFile(
		path.join(gpuiDirectory, "Cargo.toml"),
		"utf8",
	);
	const version = cargo.match(/^version\s*=\s*"([^"]+)"/m)?.[1];
	await fs.writeFile(
		path.join(helper, "Contents", "Info.plist"),
		captureHelperInfoPlist(version),
	);
	const identity = env.APPLE_SIGNING_IDENTITY || "-";
	await signCaptureHelper([
		"--force",
		"--options",
		"runtime",
		...(identity === "-" ? [] : ["--timestamp"]),
		"--entitlements",
		path.join(gpuiDirectory, "packaging", "macos", "Entitlements.plist"),
		"--sign",
		identity,
		helper,
	]);
	run("codesign", ["--verify", "--strict", helper]);
	return helper;
}

// Apple's timestamp service fails often enough that the main bundle's
// signing retries it; the helper's signing waits and retries the same way.
const captureHelperSignRetryDelays = [15_000, 30_000];

export function isCodesignTimestampFailure(output) {
	return output
		.split(/\r?\n/)
		.map((line) => line.trim())
		.some((line) =>
			/^\/.+: (?:A timestamp was expected but was not found|The timestamp service is not available)\.$/.test(
				line,
			),
		);
}

export async function signCaptureHelper(
	args,
	{
		sign = (signArgs) =>
			spawnSync("codesign", signArgs, {
				encoding: "utf8",
				stdio: ["ignore", "inherit", "pipe"],
			}),
		wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
		delays = captureHelperSignRetryDelays,
		log = (line) => process.stderr.write(line),
	} = {},
) {
	for (let attempt = 0; ; attempt++) {
		const result = sign(args);
		if (result.error) throw result.error;
		const stderr = result.stderr ?? "";
		if (stderr) log(stderr);
		if (result.status === 0) return;
		if (attempt >= delays.length || !isCodesignTimestampFailure(stderr)) {
			throw new Error(
				`codesign ${args.join(" ")} failed with ${result.signal ?? result.status}`,
			);
		}
		log(
			`Secure timestamp signing failed; retrying the capture helper in ${delays[attempt] / 1_000}s (${attempt + 1}/${delays.length}).\n`,
		);
		await wait(delays[attempt]);
	}
}

export async function writePlatformConfig(platform, { files } = {}) {
	const base = gpuiPlatformConfig(platform);
	if (!base) return null;
	const config = files
		? { bundle: { ...base.bundle, macOS: { files } } }
		: base;
	const file = path.join(gpuiDirectory, platformConfigNames[platform]);
	const contents = `${JSON.stringify(config, null, "\t")}\n`;
	const current = await fs.readFile(file, "utf8").catch(() => undefined);
	if (current !== contents) await fs.writeFile(file, contents);
	return file;
}

export function parseOptions(args) {
	const flags = new Set(["--skip-build", "--no-bundle"]);
	return {
		skipBuild: args.includes("--skip-build"),
		noBundle: args.includes("--no-bundle"),
		bundleArgs: args.filter((argument) => !flags.has(argument)),
	};
}

export async function bundleGpui(target, args, { env = process.env } = {}) {
	const { skipBuild, noBundle, bundleArgs } = parseOptions(args);
	const platform = validate(target, bundleArgs);

	if (platform === "win32")
		await verifyWindowsFfmpeg(path.join(repoRoot, "target", "ffmpeg"));

	if (!skipBuild) {
		run("bash", [
			path.join(repoRoot, "scripts", "build-gpui-binary.sh"),
			"release",
			target,
		]);
	}
	const staged = await stageMainBinary(target);
	console.log(`Staged ${staged}`);
	if (noBundle) return;
	if (platform === "darwin") {
		const helper = await stageCaptureHelper(target, staged, env);
		console.log(`Staged ${helper}`);
		await writePlatformConfig(platform, { files: captureHelperFiles(helper) });
	} else {
		await writePlatformConfig(platform);
	}
	if (platform === "linux") {
		await fs
			.access(path.join(gpuiDirectory, platformConfigNames.linux))
			.catch(() => {
				throw new Error(
					"Missing apps/desktop-gpui/tauri.linux.conf.json; run `RUST_TARGET_TRIPLE=<target> bun run cap-setup` first",
				);
			});
	}

	if (platform === "darwin") {
		const result = await buildMacosPackages(target, bundleArgs, {
			env: bundleEnvironment(env),
		});
		if (result.signal || result.code !== 0) {
			throw new Error(
				`macOS GPUI bundling failed with ${result.signal ?? result.code}`,
			);
		}
		return;
	}

	run("bun", ["run", ...bundleArguments(target, bundleArgs)], {
		cwd: gpuiDirectory,
		env: bundleEnvironment({ ...env, RUST_TARGET_TRIPLE: target }),
	});
}

if (
	process.argv[1] &&
	path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)
) {
	const [target, ...args] = process.argv.slice(2);
	bundleGpui(target, args).catch((error) => {
		console.error(error?.message ?? error);
		process.exitCode = 1;
	});
}
