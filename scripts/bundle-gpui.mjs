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
const macosBundleDeps = "target/macos-bundle-deps";
const ffmpegFramework = "Spacedrive.framework";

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
				macOS: {
					frameworks: [`${macosBundleDeps}/${ffmpegFramework}`],
				},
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

export async function verifyLinuxBundleConfig(file) {
	const contents = await fs.readFile(file, "utf8").catch((error) => {
		if (error.code !== "ENOENT") throw error;
		throw new Error(
			"Missing apps/desktop-gpui/tauri.linux.conf.json. Run `RUST_TARGET_TRIPLE=<target> bun run cap-setup` first.",
		);
	});
	const { linux } = JSON.parse(contents).bundle;
	for (const format of ["deb", "rpm", "appimage"]) {
		if (
			Object.hasOwn(linux[format]?.files ?? {}, "/usr/lib/cap/libheif.so.1")
		) {
			throw new Error(
				"Outdated tauri.linux.conf.json still bundles libheif. Run `RUST_TARGET_TRIPLE=<target> bun run cap-setup` to regenerate it.",
			);
		}
	}
}

export async function stageMacosFramework(source, destination) {
	const framework = path.join(destination, ffmpegFramework);
	await fs.rm(framework, { recursive: true, force: true });
	await fs.cp(path.join(source, ffmpegFramework), framework, {
		recursive: true,
		verbatimSymlinks: true,
		filter: (file) => path.basename(file) !== "Headers",
	});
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

export async function writePlatformConfig(platform) {
	const config = gpuiPlatformConfig(platform);
	if (!config) return null;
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
		await stageMacosFramework(
			path.join(repoRoot, "target/native-deps"),
			path.join(gpuiDirectory, macosBundleDeps),
		);
	}
	await writePlatformConfig(platform);
	if (platform === "linux") {
		await verifyLinuxBundleConfig(
			path.join(gpuiDirectory, platformConfigNames.linux),
		);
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
