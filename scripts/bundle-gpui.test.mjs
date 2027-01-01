import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
	existsSync,
	mkdirSync,
	mkdtempSync,
	readFileSync,
	rmSync,
	writeFileSync,
} from "node:fs";
import * as fs from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import {
	bundleArguments,
	bundleEnvironment,
	gpuiBinaryPath,
	gpuiDirectory,
	gpuiPlatformConfig,
	mainBinaryName,
	parseOptions,
	stageMacosFramework,
	targetPlatform,
	verifyLinuxBundleConfig,
	verifyWindowsFfmpeg,
} from "./bundle-gpui.mjs";
import { createLinuxBundleConfig } from "./linux-bundle-config.mjs";

const readJson = (relative) =>
	JSON.parse(readFileSync(new URL(relative, import.meta.url), "utf8"));

const gpuiConfig = readJson("../apps/desktop-gpui/tauri.conf.json");

// Every Cap install since 0.6.0 checks for updates at this endpoint and only
// accepts packages signed for this key, so neither can change.
const shippedUpdaterPubkey =
	"dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEUyOTAzOTdFNzJFQkRFOTMKUldTVDN1dHlmam1RNHFXb1VYTXlrQk1iMFFkcjN0YitqZlA5WnZNY0ZtQ1dvM1dxK211M3VIYUQK";

test("targets map to their packaging platform and main binary", () => {
	assert.equal(targetPlatform("aarch64-apple-darwin"), "darwin");
	assert.equal(targetPlatform("x86_64-pc-windows-msvc"), "win32");
	assert.equal(targetPlatform("x86_64-unknown-linux-gnu"), "linux");
	assert.equal(targetPlatform("wasm32-unknown-unknown"), null);
	assert.equal(mainBinaryName("x86_64-pc-windows-msvc"), "Cap.exe");
	assert.equal(mainBinaryName("aarch64-apple-darwin"), "Cap");
	assert.equal(
		gpuiBinaryPath("x86_64-pc-windows-msvc"),
		path.join(
			gpuiDirectory,
			"target/x86_64-pc-windows-msvc/release/cap-gpui.exe",
		),
	);
});

test("the GPUI app keeps the identity every existing install updates into", () => {
	assert.equal(gpuiConfig.productName, "Cap");
	assert.equal(gpuiConfig.mainBinaryName, "Cap");
	assert.equal(gpuiConfig.identifier, "so.cap.desktop");
	assert.equal(gpuiConfig.plugins.updater.pubkey, shippedUpdaterPubkey);
	assert.deepEqual(gpuiConfig.plugins.updater.endpoints, [
		"https://cdn.crabnebula.app/update/cap/cap/{{target}}/{{current_version}}",
	]);
	const installer = readFileSync(
		new URL("../apps/desktop-gpui/src/installer.rs", import.meta.url),
		"utf8",
	);
	assert.match(
		installer,
		new RegExp(
			`const UPDATER_PUBLIC_KEY: &str = "${gpuiConfig.plugins.updater.pubkey}";`,
		),
	);
	assert.deepEqual(gpuiConfig.plugins["deep-link"], {
		desktop: { schemes: ["cap-desktop"] },
	});
	assert.equal(gpuiConfig.bundle.createUpdaterArtifacts, true);
});

test("every committed file the GPUI bundle references exists", () => {
	const files = [
		...gpuiConfig.bundle.icon,
		gpuiConfig.bundle.macOS.entitlements,
		gpuiConfig.bundle.macOS.dmg.background,
		gpuiConfig.bundle.windows.nsis.headerImage,
		gpuiConfig.bundle.windows.nsis.sidebarImage,
		gpuiConfig.bundle.windows.nsis.installerIcon,
		gpuiConfig.bundle.windows.nsis.installerHooks,
		"Info.plist",
	];
	for (const file of files) {
		assert.ok(existsSync(path.join(gpuiDirectory, file)), file);
	}
	for (const source of Object.keys(gpuiConfig.bundle.resources)) {
		assert.ok(
			existsSync(path.join(gpuiDirectory, path.dirname(source))),
			source,
		);
	}
	for (const binary of gpuiConfig.bundle.externalBin) {
		assert.ok(
			existsSync(path.join(gpuiDirectory, path.dirname(binary))),
			binary,
		);
	}
});

test("the GPUI bundle ships one CLI sidecar instead of two identical copies", () => {
	const names = gpuiConfig.bundle.externalBin.map((binary) =>
		path.basename(binary),
	);
	assert.deepEqual(names, ["cap-muxer", "cap-cli"]);
	assert.equal(gpuiConfig.bundle.windows.webviewInstallMode.type, "skip");
	assert.ok(
		!Object.values(gpuiConfig.bundle.resources).some((destination) =>
			destination.includes("rive"),
		),
	);
});

test("the Windows installer compresses with a window large enough to span both binaries", () => {
	assert.equal(gpuiConfig.bundle.windows.nsis.compression, "lzma");
	const hooks = readFileSync(
		path.join(gpuiDirectory, gpuiConfig.bundle.windows.nsis.installerHooks),
		"utf8",
	);
	const directives = hooks
		.split(/\r?\n/)
		.filter((line) => line.trim() && !line.trim().startsWith(";"));
	assert.equal(directives[0], "SetCompressorDictSize 128");
	assert.ok(
		directives.indexOf("SetCompressorDictSize 128") <
			directives.findIndex((line) => line.startsWith("!macro")),
	);
});

test("the Windows installer ends idle MCP servers but never a CLI recording", () => {
	const hooks = readFileSync(
		path.join(gpuiDirectory, gpuiConfig.bundle.windows.nsis.installerHooks),
		"utf8",
	);
	const macro = (name) =>
		hooks.match(
			new RegExp(`!macro ${name}\\r?\\n([\\s\\S]*?)!macroend`),
		)?.[1] ?? "";
	for (const hook of ["NSIS_HOOK_PREINSTALL", "NSIS_HOOK_PREUNINSTALL"]) {
		assert.match(macro(hook), /!insertmacro EndCapMcpServers/, hook);
	}
	assert.match(
		macro("NSIS_HOOK_PREINSTALL"),
		/CheckIfAppIsRunning "cap-gpui\.exe"/,
	);
	assert.doesNotMatch(hooks, /CheckIfAppIsRunning "cap-cli\.exe"/);
	const end = macro("EndCapMcpServers");
	assert.match(end, /\$\$_\.ExecutablePath -eq \$\$cli/);
	assert.match(end, /-match '\\smcp\\s\+serve\(\\s\|\$\$\)'/);
	assert.match(end, /Join-Path \$\$env:CAP_INSTALL_DIR 'cap-cli\.exe'/);
	const lines = end
		.split(/\r?\n/)
		.map((line) => line.trim())
		.filter(Boolean);
	assert.equal(lines[0], "Push $0");
	assert.deepEqual(lines.slice(-2), ["Pop $0", "Pop $0"]);
	assert.equal(lines.filter((line) => line.startsWith("Push ")).length, 1);
});

test("macOS bundles the staged libraries and Windows uses the native dependencies", () => {
	assert.deepEqual(gpuiPlatformConfig("darwin"), {
		bundle: {
			macOS: {
				frameworks: ["target/macos-bundle-deps/Spacedrive.framework"],
			},
			resources: {
				"../../target/native-deps/onnxruntime/lib/libonnxruntime.dylib":
					"onnxruntime/lib/libonnxruntime.dylib",
				"../../packaging/licenses/macos/NOTICE.txt": "licenses/NOTICE.txt",
				"src/text_capture/PaddleOCR-NOTICE.txt":
					"licenses/paddleocr/NOTICE.txt",
				"../../packaging/licenses/onnxruntime/LICENSE.txt":
					"licenses/onnxruntime/LICENSE.txt",
				"../../packaging/licenses/whisper.cpp/LICENSE.txt":
					"licenses/whisper.cpp/LICENSE.txt",
			},
		},
	});
	const windows = gpuiPlatformConfig("win32").bundle.resources;
	assert.equal(windows["../../target/ffmpeg/bin/*.dll"], "./");
	assert.equal(windows["../../target/native-deps/onnxruntime/lib/*.dll"], "./");
	assert.equal(
		windows["../../target/native-deps/onnxruntime/lib/ThirdPartyNotices.txt"],
		"licenses/onnxruntime/ThirdPartyNotices.txt",
	);
	assert.equal(windows["../../target/native-deps/vcruntime/*.dll"], "./");
	assert.equal(
		windows["../../target/ffmpeg/LICENSE"],
		"licenses/ffmpeg/LICENSE.txt",
	);
	assert.equal(
		windows["../../packaging/licenses/windows/NOTICE.txt"],
		"licenses/NOTICE.txt",
	);
	assert.equal(
		windows["../../packaging/licenses/onnxruntime/LICENSE.txt"],
		"licenses/onnxruntime/LICENSE.txt",
	);
	assert.equal(gpuiPlatformConfig("linux"), null);
});

test("the Windows installer copies nothing while a CLI from this install runs", () => {
	const hooks = readFileSync(
		path.join(gpuiDirectory, gpuiConfig.bundle.windows.nsis.installerHooks),
		"utf8",
	);
	const macro = (name) =>
		hooks.match(
			new RegExp(`!macro ${name}(?: [A-Z_]+)?\\r?\\n([\\s\\S]*?)!macroend`),
		)?.[1] ?? "";
	for (const hook of ["NSIS_HOOK_PREINSTALL", "NSIS_HOOK_PREUNINSTALL"]) {
		const body = macro(hook);
		assert.match(body, /!insertmacro WaitForCapCommandLineTools "/, hook);
		assert.ok(
			body.indexOf("EndCapMcpServers") <
				body.indexOf("WaitForCapCommandLineTools"),
			hook,
		);
	}
	const wait = macro("WaitForCapCommandLineTools");
	assert.match(
		wait,
		/\$\$_\.Name -eq 'cap-cli\.exe' -or \$\$_\.Name -eq 'cap-muxer\.exe'/,
	);
	assert.match(wait, /GetDirectoryName\(\$\$_\.ExecutablePath\) -eq \$\$dir/);
	assert.match(wait, /exit 2 \} catch \{ exit 0 \}/);
	assert.match(wait, /\$\{If\} \$0 == 2/);
	const probe = wait.indexOf('FindProcessCurrentUser "cap-cli.exe"');
	assert.ok(probe >= 0 && probe < wait.indexOf("nsExec::ExecToStack"));
	assert.match(wait, /FindProcessCurrentUser "cap-muxer\.exe"/);
	assert.match(
		wait,
		/MB_RETRYCANCEL[^\n]*\/SD IDCANCEL IDRETRY \$\{CapToolsCheck\}/,
	);
	assert.match(wait, /Abort "\$\{ABORT_TEXT\}"/);
	const lines = wait
		.split(/\r?\n/)
		.map((line) => line.trim())
		.filter(Boolean);
	assert.deepEqual(lines.slice(1, 3), ["Push $0", "Push $1"]);
	assert.deepEqual(lines.slice(-3), [
		"Pop $1",
		"Pop $0",
		"!undef CapToolsCheck",
	]);
});

test("Linux bundling rejects old configs that ship libheif without its notice", async (t) => {
	const root = await fs.mkdtemp(path.join(tmpdir(), "cap bundle "));
	t.after(() => fs.rm(root, { recursive: true, force: true }));
	const file = path.join(root, "tauri.linux.conf.json");
	await assert.rejects(verifyLinuxBundleConfig(file), /Missing .*cap-setup/);
	for (const format of ["deb", "rpm", "appimage"]) {
		const config = createLinuxBundleConfig([
			"libavcodec.so.61",
			"libheif.so.1",
		]);
		await fs.writeFile(file, JSON.stringify(config));
		await verifyLinuxBundleConfig(file);
		config.bundle.linux[format].files["/usr/lib/cap/libheif.so.1"] =
			"../../target/native-deps/cap-deb-libs/libheif.so.1";
		await fs.writeFile(file, JSON.stringify(config));
		await assert.rejects(verifyLinuxBundleConfig(file), /libheif.*cap-setup/);
	}
});

test(
	"macOS stages a relocatable framework without headers and preserves the SDK",
	{
		skip: process.platform === "win32",
	},
	async (t) => {
		const root = await fs.mkdtemp(path.join(tmpdir(), "cap bundle "));
		t.after(() => fs.rm(root, { recursive: true, force: true }));
		const sdk = path.join(root, "native-deps");
		const stage = path.join(root, "stage");
		const framework = "Spacedrive.framework";
		const version = path.join(sdk, framework, "Versions/A");
		for (const dir of ["Headers", "Libraries", "Resources"]) {
			await fs.mkdir(path.join(version, dir), { recursive: true });
			await fs.symlink(
				`Versions/Current/${dir}`,
				path.join(sdk, framework, dir),
			);
		}
		await fs.symlink("A", path.join(version, "../Current"));
		await fs.writeFile(path.join(version, "Headers/avcodec.h"), "header");
		await fs.writeFile(path.join(version, "Resources/LICENSE"), "license");
		await fs.writeFile(path.join(version, "Libraries/codec.1.dylib"), "codec");
		await fs.symlink(
			"codec.1.dylib",
			path.join(version, "Libraries/codec.dylib"),
		);

		await stageMacosFramework(sdk, stage);
		assert.equal(
			await fs.readFile(path.join(version, "Headers/avcodec.h"), "utf8"),
			"header",
		);
		const bundled = path.join(stage, framework);
		for (const dir of ["Headers", "Versions/A/Headers"]) {
			await assert.rejects(fs.lstat(path.join(bundled, dir)), {
				code: "ENOENT",
			});
		}
		await fs.rename(sdk, path.join(root, "moved"));
		assert.equal(
			await fs.readFile(path.join(bundled, "Resources/LICENSE"), "utf8"),
			"license",
		);
		assert.equal(
			await fs.readFile(path.join(bundled, "Libraries/codec.dylib"), "utf8"),
			"codec",
		);
	},
);

test("tauri bundle runs against the GPUI crate with its pinned toolchain", () => {
	assert.deepEqual(bundleArguments("x86_64-unknown-linux-gnu", ["--verbose"]), [
		"tauri",
		"bundle",
		"--target",
		"x86_64-unknown-linux-gnu",
		"--verbose",
	]);
	const environment = bundleEnvironment({ PATH: "/bin" });
	assert.equal(environment.PATH, "/bin");
	assert.equal(environment.TAURI_APP_PATH, gpuiDirectory);
	assert.match(environment.RUSTUP_TOOLCHAIN, /^\d+\.\d+\.\d+$/);
});

test("signing builds can stop before bundling and rebundle without rebuilding", () => {
	assert.deepEqual(parseOptions(["--no-bundle"]), {
		skipBuild: false,
		noBundle: true,
		bundleArgs: [],
	});
	assert.deepEqual(parseOptions(["--skip-build", "--bundles", "nsis"]), {
		skipBuild: true,
		noBundle: false,
		bundleArgs: ["--bundles", "nsis"],
	});
});

test("the licence texts the macOS and Windows bundles ship are committed", () => {
	for (const platform of ["darwin", "win32"]) {
		const sources = Object.keys(gpuiPlatformConfig(platform).bundle.resources);
		assert.ok(sources.some((source) => source.endsWith("/NOTICE.txt")));
		for (const source of sources.filter(
			(source) =>
				source.startsWith("../../packaging/") ||
				source.startsWith("src/text_capture/"),
		)) {
			assert.ok(existsSync(path.join(gpuiDirectory, source)), source);
		}
	}
});

test("Windows rejects stale FFmpeg DLLs and changed package files", async (t) => {
	const root = mkdtempSync(path.join(tmpdir(), "cap-ffmpeg-"));
	t.after(() => rmSync(root, { recursive: true, force: true }));
	const bin = path.join(root, "bin");
	mkdirSync(bin);
	const stale = path.join(bin, "obsolete.DLL");
	writeFileSync(stale, "old");
	await assert.rejects(verifyWindowsFfmpeg(root), /Unexpected FFmpeg DLL/);
	rmSync(stale);
	await assert.rejects(verifyWindowsFfmpeg(root), /ENOENT/);
	writeFileSync(path.join(bin, "avcodec-61.dll"), "wrong bytes");
	await assert.rejects(
		verifyWindowsFfmpeg(root),
		/SHA-256 mismatch.*avcodec-61/,
	);
});

test("FFmpeg notices link to the source archives for the builds used by setup", () => {
	const setup = readFileSync(new URL("./setup.js", import.meta.url), "utf8");
	const notice = (directory) =>
		readFileSync(
			new URL(`../packaging/${directory}/NOTICE.txt`, import.meta.url),
			"utf8",
		);
	const builds = [
		...setup.matchAll(
			/const NATIVE_DEPS_VERSION = "([^"]+)";[\s\S]*?const NATIVE_DEPS_ASSETS = \{([^}]+)\}/g,
		),
	];
	assert.equal(builds.length, 2);
	for (const [, version, assets] of builds) {
		const directories = assets.includes("-darwin-")
			? ["licenses/macos"]
			: ["linux/licenses/deb", "linux/licenses/rpm", "linux/licenses/appimage"];
		const names = [...assets.matchAll(/"(native-deps-[^"]+)\.tar\.xz"/g)];
		assert.equal(names.length, 2);
		for (const directory of directories) {
			const contents = notice(directory);
			for (const [, name] of names) {
				const url = `https://github.com/spacedriveapp/native-deps/releases/download/${version}/${name}-src.tar.xz`;
				assert.ok(contents.includes(url), `${directory} must include ${url}`);
			}
		}
	}
	const windows = notice("licenses/windows");
	const version = setup.match(/const FFMPEG_VERSION = "([^"]+)"/)?.[1];
	assert.ok(version);
	assert.ok(
		windows.includes(
			`https://github.com/GyanD/codexffmpeg/releases/tag/${version}`,
		),
	);
	assert.ok(
		windows.includes(
			"https://github.com/FFmpeg/FFmpeg/archive/b08d7969c550a804a59511c7b83f2dd8cc0499b8.tar.gz",
		),
	);
});

test(
	"release asset selection rejects missing, empty and duplicate packages and missing signatures",
	{ skip: process.platform === "win32" },
	(t) => {
		const workflow = readFileSync(
			new URL("../.github/workflows/desktop-release.yml", import.meta.url),
			"utf8",
		);
		const script = workflow
			.split("- name: Locate release assets")[1]
			.split("run: |")[1]
			.split("\n        env:")[0];
		const root = mkdtempSync(path.join(tmpdir(), "cap-release-"));
		t.after(() => rmSync(root, { recursive: true, force: true }));
		function locate(runner, version = "0.7.0") {
			writeFileSync(path.join(root, "outputs"), "");
			const result = spawnSync("bash", ["-c", script], {
				cwd: root,
				encoding: "utf8",
				env: {
					PATH: process.env.PATH,
					CAP_BUNDLE: "Cap bundle",
					GITHUB_OUTPUT: "outputs",
					RUNNER_OS: runner,
					VERSION: version,
				},
			});
			assert.ifError(result.error);
			return {
				status: result.status,
				outputs: readFileSync(path.join(root, "outputs"), "utf8").trim(),
			};
		}
		function put(file, contents = "fixture") {
			const name = path.join(root, "Cap bundle", file);
			mkdirSync(path.dirname(name), { recursive: true });
			writeFileSync(name, contents);
		}
		assert.equal(locate("Windows").status, 1);
		put("nsis/Cap.exe", "");
		put("nsis/Cap.exe.sig");
		assert.equal(locate("Windows").status, 1);
		put("nsis/Cap.exe");
		assert.deepEqual(locate("Windows"), {
			status: 0,
			outputs: "cap_installer=Cap bundle/nsis/Cap.exe",
		});
		put("nsis/other.exe");
		assert.equal(locate("Windows").status, 1);
		put("dmg/Cap.dmg");
		put("macos/Cap.app.tar.gz");
		assert.equal(locate("macOS").status, 1);
		put("macos/Cap.app.tar.gz.sig");
		assert.deepEqual(locate("macOS"), {
			status: 0,
			outputs:
				"cap_dmg=Cap bundle/dmg/Cap.dmg\ncap_update=Cap bundle/macos/Cap.app.tar.gz",
		});
		for (const file of [
			"deb/Cap.deb",
			"appimage/Cap.AppImage",
			"arch/Cap.pkg.tar.zst",
		]) {
			put(file);
			put(`${file}.sig`);
		}
		assert.equal(locate("Linux").status, 1);
		const nightly = locate("Linux", "0.7.0-nightly.1");
		assert.equal(nightly.status, 0);
		assert.doesNotMatch(nightly.outputs, /cap_rpm/);
		put("rpm/Cap.rpm");
		put("rpm/Cap.rpm.sig");
		assert.deepEqual(locate("Linux"), {
			status: 0,
			outputs: `${nightly.outputs}\ncap_rpm=Cap bundle/rpm/Cap.rpm`,
		});
	},
);
